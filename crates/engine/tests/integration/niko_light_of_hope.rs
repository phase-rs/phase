//! Niko, Light of Hope (DSK) — middle clause of the {2},{T} activated ability:
//! "Shards you control become copies of it until the next end step."
//!
//! Mass become-copy (`Effect::BecomeCopy.recipient`) with a turn-agnostic
//! end-step expiry (`PlayerScope::AnyTurn`). Runtime tests drive the real
//! activation pipeline (GameScenario + GameRunner::activate(..).resolve()) and
//! assert measured state deltas, never AST-internal flags.

use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, ControllerRef, Duration, Effect, PlayerScope, TargetFilter, TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::CardId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::ObjectId;

/// Niko's activated ability, verbatim (DSK). Only the MIDDLE clause is the gap
/// this change closes; exile + return already parsed.
const NIKO_ABILITY: &str = "{2}, {T}: Exile target nonlegendary creature you control. \
     Shards you control become copies of it until the next end step. \
     Return it to the battlefield under its owner's control at the beginning of the next end step.";

/// Shifting Woodland (single-subject become-copy) — the byte-identity regression
/// card for the `recipient` field.
const SHIFTING_WOODLAND_ORACLE: &str = concat!(
    "This land enters tapped unless you control a Forest.\n",
    "{T}: Add {G}.\n",
    "Delirium — {2}{G}{G}: This land becomes a copy of target permanent card in your graveyard until end of turn. ",
    "Activate only if there are four or more card types among cards in your graveyard."
);

/// Walk a chained `AbilityDefinition`, collecting one effect per node
/// (parent then each nested `sub_ability`).
fn flatten_effects(def: &AbilityDefinition) -> Vec<&Effect> {
    let mut out = Vec::new();
    let mut node = Some(def);
    while let Some(d) = node {
        out.push(&*d.effect);
        node = d.sub_ability.as_deref();
    }
    out
}

fn parse_niko() -> engine::parser::oracle::ParsedAbilities {
    parse_oracle_text(
        NIKO_ABILITY,
        "Niko, Light of Hope",
        &[],
        &["Legendary".into(), "Creature".into()],
        &["Human".into(), "Wizard".into()],
    )
}

/// Extract the (single) `BecomeCopy` effect from Niko's parsed activated ability.
fn niko_become_copy(parsed: &engine::parser::oracle::ParsedAbilities) -> Effect {
    let ability = parsed
        .abilities
        .iter()
        .find(|a| {
            flatten_effects(a)
                .iter()
                .any(|e| matches!(e, Effect::BecomeCopy { .. }))
        })
        .expect("Niko's activated ability must contain a BecomeCopy");
    flatten_effects(ability)
        .into_iter()
        .find(|e| matches!(e, Effect::BecomeCopy { .. }))
        .cloned()
        .expect("BecomeCopy node")
}

/// Add a colorless Shard enchantment (subtype "Shard") controlled by P0. Pure
/// enchantment (no P/T) so it survives on the battlefield until it copies a
/// creature; mirrors Niko's real Shard tokens.
fn add_shard(scenario: &mut GameScenario, name: &str) -> ObjectId {
    let mut b = scenario.add_creature(P0, name, 0, 0);
    b.as_enchantment().with_subtypes(vec!["Shard"]);
    b.id()
}

fn add_niko(scenario: &mut GameScenario) -> ObjectId {
    let mut b = scenario.add_creature(P0, "Niko, Light of Hope", 3, 4);
    b.as_legendary();
    b.from_oracle_text(NIKO_ABILITY);
    b.id()
}

/// Two white mana — enough for the {2} generic activation cost.
fn fund_two(scenario: &mut GameScenario) {
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 2],
    );
}

/// Advance the active player's turn to its end step, answering combat's
/// turn-based actions with "no attackers/blockers" so a player who controls
/// creatures still reaches the End step (plain `advance_to_end_step` halts at
/// the DeclareAttackers prompt).
fn drive_to_end_step(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    for _ in 0..24 {
        if runner.state().phase == Phase::End {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                let _ = runner.declare_attackers(&[]);
            }
            WaitingFor::DeclareBlockers { .. } => {
                let _ = runner.declare_blockers(&[]);
            }
            WaitingFor::Priority { .. } => {
                let _ = runner.act(GameAction::PassPriority);
            }
            _ => break,
        }
    }
}

// ── (a) Parser shape ──────────────────────────────────────────────────────
//
// Niko's activated ability lowers to a 3-effect chain: exile → BecomeCopy →
// return delayed trigger, with the middle clause fully supported (no
// `Effect::Unimplemented`). Reach-guard: the exile + return clauses are still
// present/unchanged, so the new plural arm did not steal or drop them.
#[test]
fn a_parser_lowers_middle_clause_between_exile_and_return() {
    let parsed = parse_niko();
    let ability = parsed
        .abilities
        .iter()
        .find(|a| {
            flatten_effects(a)
                .iter()
                .any(|e| matches!(e, Effect::BecomeCopy { .. }))
        })
        .expect("activated ability with BecomeCopy");
    let chain = flatten_effects(ability);
    assert_eq!(chain.len(), 3, "exile → become-copy → return: {chain:#?}");

    // Reach-guard #1: clause 0 is still the exile (ChangeZone → Exile).
    match chain[0] {
        Effect::ChangeZone { destination, .. } => {
            assert_eq!(*destination, Zone::Exile, "clause 0 must exile the donor");
        }
        other => panic!("clause 0 expected exile ChangeZone, got {other:#?}"),
    }

    // The middle clause — the gap this change closes.
    match chain[1] {
        Effect::BecomeCopy {
            target,
            recipient,
            duration,
            ..
        } => {
            assert_eq!(
                *target,
                TargetFilter::ParentTarget,
                "donor = the exiled 'it'"
            );
            match recipient {
                engine::types::ability::CopyRecipient::Untargeted(TargetFilter::Typed(tf)) => {
                    assert!(
                        tf.type_filters
                            .contains(&TypeFilter::Subtype("Shard".to_string())),
                        "recipient must be Shard-typed: {tf:#?}"
                    );
                    assert_eq!(
                        tf.controller,
                        Some(ControllerRef::You),
                        "recipient = Shards YOU control"
                    );
                }
                other => panic!("recipient must be a typed group, got {other:#?}"),
            }
            assert_eq!(
                *duration,
                Some(Duration::UntilNextStepOf {
                    step: Phase::End,
                    player: PlayerScope::AnyTurn,
                }),
                "turn-agnostic 'until the next end step'"
            );
        }
        other => panic!("clause 1 expected BecomeCopy, got {other:#?}"),
    }

    // Reach-guard #2: clause 2 is still the return delayed trigger.
    assert!(
        matches!(chain[2], Effect::CreateDelayedTrigger { .. }),
        "clause 2 must be the return delayed trigger, got {:#?}",
        chain[2]
    );

    // The gap is closed: no Unimplemented anywhere in the chain.
    for e in &chain {
        assert!(
            !matches!(e, Effect::Unimplemented { .. }),
            "no clause may lower to Unimplemented: {e:#?}"
        );
    }
}

// ── (b) Locked recipient set (CR 611.2c) ──────────────────────────────────
//
// A pre-existing Shard becomes a copy of the exiled creature (the ParentTarget
// donor); a bystander creature is untouched; and a Shard that ENTERS AFTER
// resolution is NOT retroactively swept into the copy set.
#[test]
fn b_locked_recipient_set_cr_611_2c() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund_two(&mut scenario);
    let niko = add_niko(&mut scenario);
    let shard1 = add_shard(&mut scenario, "Shard");
    let donor_a = {
        let mut b = scenario.add_creature(P0, "Ogre Warrior", 5, 5);
        b.with_subtypes(vec!["Ogre"]);
        b.id()
    };
    let donor_b = {
        let mut b = scenario.add_creature(P0, "Grizzly Bear", 2, 2);
        b.with_subtypes(vec!["Bear"]);
        b.id()
    };
    let mut runner = scenario.build();

    let outcome = runner.activate(niko, 0).target_object(donor_a).resolve();

    // Reach-guard: the pre-existing Shard DID become a copy of donor A.
    let s1 = &outcome.state().objects[&shard1];
    assert_eq!(s1.name, "Ogre Warrior", "pre-existing Shard copies donor A");
    assert_eq!(s1.power(Reader::Outside), Some(5));
    assert_eq!(s1.toughness(Reader::Outside), Some(5));

    // Bystander B (not targeted) is untouched.
    let b = &outcome.state().objects[&donor_b];
    assert_eq!(b.name, "Grizzly Bear");
    assert_eq!(b.power(Reader::Outside), Some(2));

    // Donor A was exiled (keep-green exile clause).
    assert_eq!(outcome.zone_of(donor_a), Zone::Exile);

    // CR 611.2c: a Shard that enters AFTER the effect began is not part of the
    // locked set — it stays a plain Shard.
    let shard2 = create_object(
        runner.state_mut(),
        CardId(9999),
        P0,
        "Shard".to_string(),
        Zone::Battlefield,
    );
    {
        let o = runner.state_mut().objects.get_mut(&shard2).unwrap();
        o.card_types.subtypes.push("Shard".to_string());
        o.base_card_types = o.card_types.clone();
    }
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&shard2].name,
        "Shard",
        "a Shard entering after resolution must stay a plain Shard (locked set)"
    );
}

// ── (d→F) Donor-≠-Niko discriminator ──────────────────────────────────────
//
// The copy is of the exiled DONOR, not of Niko. Fails if someone implemented
// the wrong "copy Niko" premise: the Shard must be the donor's 5/5 Ogre, never
// Niko's 3/4 Human Wizard.
#[test]
fn d_copies_the_donor_not_niko() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund_two(&mut scenario);
    let niko = add_niko(&mut scenario);
    let shard = add_shard(&mut scenario, "Shard");
    let donor = {
        let mut b = scenario.add_creature(P0, "Ogre Warrior", 5, 5);
        b.with_subtypes(vec!["Ogre"]);
        b.id()
    };
    let mut runner = scenario.build();

    let outcome = runner.activate(niko, 0).target_object(donor).resolve();

    let copy = &outcome.state().objects[&shard];
    // Matches the DONOR.
    assert_eq!(copy.name, "Ogre Warrior");
    assert_eq!(copy.power(Reader::Outside), Some(5));
    assert_eq!(copy.toughness(Reader::Outside), Some(5));
    assert!(copy.card_types.subtypes.iter().any(|s| s == "Ogre"));
    // Explicitly NOT Niko's identity.
    assert_ne!(copy.name, "Niko, Light of Hope");
    assert_ne!(copy.power(Reader::Outside), Some(3));
    assert_ne!(copy.toughness(Reader::Outside), Some(4));
}

// ── (c) Opponent-turn co-fire — the AnyTurn discriminator ─────────────────
//
// Activated at instant speed on an OPPONENT's turn: at THAT opponent's end step
// the Shards revert to plain Shards AND the exiled creature returns — the same
// end step, not a turn later. Under a `PlayerScope::Controller` scope the copies
// would survive the opponent's end step (pruned only on the controller's own),
// persisting a rotation past the return; this test fails in that world.
#[test]
fn c_opponent_turn_co_fire_reverts_and_returns() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund_two(&mut scenario);
    let niko = add_niko(&mut scenario);
    let shard = add_shard(&mut scenario, "Shard");
    let donor = {
        let mut b = scenario.add_creature(P0, "Ogre Warrior", 5, 5);
        b.with_subtypes(vec!["Ogre"]);
        b.id()
    };
    let mut runner = scenario.build();
    // Make it the OPPONENT's (P1's) turn, with Niko's controller (P0) holding
    // priority — a legal instant-speed activation window.
    {
        let st = runner.state_mut();
        st.active_player = P1;
        st.priority_player = P0;
        st.waiting_for = WaitingFor::Priority { player: P0 };
    }

    let outcome = runner.activate(niko, 0).target_object(donor).resolve();
    // Sanity: the Shard IS a copy right after resolution (before any end step).
    assert_eq!(
        outcome.state().objects[&shard].name,
        "Ogre Warrior",
        "copy active while the effect persists"
    );
    assert_eq!(outcome.zone_of(donor), Zone::Exile);

    // Advance to the opponent's (P1's) end step. The end-step prune runs at End
    // entry (before end-step triggers), so the turn-agnostic copy expires here.
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(
        runner.state().active_player,
        P1,
        "we are at the OPPONENT's end step"
    );
    evaluate_layers(runner.state_mut());

    // Discriminator: the Shard reverted at the OPPONENT's end step.
    assert_eq!(
        runner.state().objects[&shard].name,
        "Shard",
        "turn-agnostic copy must revert at the FIRST (opponent's) end step"
    );

    // Co-fire: the return delayed trigger (AtNextPhase{End}) resolves at the same
    // end step, so the exiled creature is back on the battlefield.
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&donor].zone,
        Zone::Battlefield,
        "the exiled creature returns at the same (opponent's) end step"
    );
}

// Positive reach-guard for (c): on the controller's OWN turn the copy co-fires
// and reverts at the controller's end step — proves the revert mechanism fires
// at all (both AnyTurn and Controller pass this; it is the reach-guard).
#[test]
fn c_reach_guard_your_turn_reverts_at_own_end_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund_two(&mut scenario);
    let niko = add_niko(&mut scenario);
    let shard = add_shard(&mut scenario, "Shard");
    let donor = {
        let mut b = scenario.add_creature(P0, "Ogre Warrior", 5, 5);
        b.with_subtypes(vec!["Ogre"]);
        b.id()
    };
    let mut runner = scenario.build();

    let outcome = runner.activate(niko, 0).target_object(donor).resolve();
    assert_eq!(outcome.state().objects[&shard].name, "Ogre Warrior");

    drive_to_end_step(&mut runner);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().active_player, P0);
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&shard].name,
        "Shard",
        "copy reverts at the controller's own next end step"
    );
}

// ── (e) Recipient is not a target ─────────────────────────────────────────
//
// `Effect::target_filter()` surfaces only the donor (`ParentTarget`); the
// recipient set is never a target slot. Fails if someone wired `recipient`
// through the targeting machinery.
#[test]
fn e_recipient_is_not_a_target() {
    let parsed = parse_niko();
    let become_copy = niko_become_copy(&parsed);
    assert_eq!(
        become_copy.target_filter(),
        Some(&TargetFilter::ParentTarget),
        "only the donor is a target; the recipient set is not"
    );
    // Guard: the recipient really is the distinct Shard group (so the assertion
    // above is not vacuously matching a SelfRef donor).
    match &become_copy {
        Effect::BecomeCopy { recipient, .. } => assert!(
            matches!(
                recipient,
                engine::types::ability::CopyRecipient::Untargeted(TargetFilter::Typed(_))
            ),
            "recipient is the typed Shard group, distinct from the donor"
        ),
        _ => unreachable!(),
    }
}

// ── (f) Single-subject regression — byte-identical card-data ──────────────
//
// A real existing single-subject BecomeCopy card (Shifting Woodland) keeps
// `recipient == SelfRef`, and SelfRef is skip-serialized, so its serialized
// effect omits `recipient` entirely — existing card-data is byte-identical.
#[test]
fn f_single_subject_recipient_selfref_omitted_from_json() {
    let parsed = parse_oracle_text(
        SHIFTING_WOODLAND_ORACLE,
        "Shifting Woodland",
        &[],
        &["Land".to_string()],
        &[],
    );
    let copy = parsed
        .abilities
        .iter()
        .find(|a| matches!(&*a.effect, Effect::BecomeCopy { .. }))
        .expect("Shifting Woodland has a Delirium BecomeCopy");

    match &*copy.effect {
        Effect::BecomeCopy { recipient, .. } => {
            assert_eq!(
                *recipient,
                engine::types::ability::CopyRecipient::Source,
                "single-subject copy recipient defaults to the ability's own source"
            );
        }
        other => panic!("expected BecomeCopy, got {other:?}"),
    }

    let json = serde_json::to_string(&*copy.effect).expect("serialize effect");
    assert!(
        !json.contains("recipient"),
        "SelfRef recipient must be skip-serialized (byte-identical card-data): {json}"
    );
}

// ── (g) Deserialization normalizes a context-ref `Target` ─────────────────
//
// CR 115.1 + CR 608.2k: `CopyRecipient::announced_filter` is unconditional for
// `Target`, because six authorities (both slot builders, both target assigners,
// the chain target-sink predicate, and the resolver's copy-source index) must
// agree on whether slot 0 is the recipient. The parser can never emit a
// context-ref `Target`, but `Deserialize` is a second entry point: a hand-edited
// or corrupted mid-resolution snapshot could otherwise introduce
// `Target(TriggeringSource)`, which announces a slot for an object no player
// chooses and collapses the recipient onto the copy source.
#[test]
fn g_deserializing_a_context_ref_target_recipient_normalizes_to_untargeted() {
    use engine::types::ability::CopyRecipient;

    // Reach guard: the ordinary announced shape survives deserialization
    // unchanged, so the normalization below cannot pass by flattening
    // everything to `Untargeted`.
    let announced: Effect = serde_json::from_str(
        r#"{"type":"BecomeCopy","target":{"type":"Any"},
            "recipient":{"type":"Target","filter":{"type":"Typed","type_filters":["Artifact"],"controller":"You","properties":[]}}}"#,
    )
    .expect("announced recipient must deserialize");
    let Effect::BecomeCopy { recipient, .. } = &announced else {
        panic!("expected BecomeCopy, got {announced:?}");
    };
    assert!(
        matches!(recipient, CopyRecipient::Target(_)),
        "a non-context-ref Target must stay announced, got {recipient:?}"
    );
    assert!(recipient.announced_filter().is_some());

    // THE DISCRIMINATING ROW: a context ref in the announced position is
    // normalized on the way in, so no consumer ever sees it.
    let corrupted: Effect = serde_json::from_str(
        r#"{"type":"BecomeCopy","target":{"type":"Any"},
            "recipient":{"type":"Target","filter":{"type":"TriggeringSource"}}}"#,
    )
    .expect("context-ref recipient must still deserialize");
    let Effect::BecomeCopy { recipient, .. } = &corrupted else {
        panic!("expected BecomeCopy, got {corrupted:?}");
    };
    assert_eq!(
        *recipient,
        CopyRecipient::Untargeted(TargetFilter::TriggeringSource),
        "a context-ref Target must normalize to Untargeted on deserialization"
    );
    assert!(
        recipient.announced_filter().is_none(),
        "a normalized context ref must announce no target slot"
    );
}

/// Collect every `BecomeCopy` effect across a card's abilities and triggers.
fn all_become_copies(parsed: &engine::parser::oracle::ParsedAbilities) -> Vec<Effect> {
    let mut out = Vec::new();
    let mut scan = |def: &AbilityDefinition| {
        for e in flatten_effects(def) {
            if matches!(e, Effect::BecomeCopy { .. }) {
                out.push(e.clone());
            }
        }
    };
    for a in &parsed.abilities {
        scan(a);
    }
    for trg in &parsed.triggers {
        if let Some(exec) = trg.execute.as_deref() {
            scan(exec);
        }
    }
    out
}

// ── Build-for-the-class: the plural arm covers a category, not just Niko ──
//
// The two other DB cards whose Oracle text contains "become copies of" — both
// Unimplemented before this change — now lower to a `BecomeCopy` with the
// correct typed recipient group (Shapeshifters / other creatures). This is the
// measured coverage GAIN behind REGRESSED=0: the only cards the new plural
// "copies of" arm touches are the three that gain coverage.
#[test]
fn plural_arm_covers_recipient_class_not_just_niko() {
    // Absorb Identity: "You may have Shapeshifters you control become copies of
    // that creature until end of turn."
    let absorb = parse_oracle_text(
        "Return target creature to its owner's hand. You may have Shapeshifters you control become copies of that creature until end of turn.",
        "Absorb Identity",
        &[],
        &["Creature".to_string()],
        &["Shapeshifter".to_string(), "Rogue".to_string()],
    );
    let ac = all_become_copies(&absorb);
    assert_eq!(
        ac.len(),
        1,
        "Absorb Identity's clause lowers to one BecomeCopy"
    );
    match &ac[0] {
        Effect::BecomeCopy {
            recipient,
            duration,
            ..
        } => {
            match recipient {
                engine::types::ability::CopyRecipient::Untargeted(TargetFilter::Typed(tf)) => {
                    assert!(
                        tf.type_filters
                            .contains(&TypeFilter::Subtype("Shapeshifter".to_string()))
                            && tf.controller == Some(ControllerRef::You),
                        "recipient = Shapeshifters you control: {tf:#?}"
                    )
                }
                other => panic!("recipient must be a typed group: {other:#?}"),
            }
            assert_eq!(*duration, Some(Duration::UntilEndOfTurn));
        }
        other => panic!("expected BecomeCopy, got {other:#?}"),
    }

    // Deceiver of Form: "you may have creatures you control other than this
    // creature become copies of that card until end of turn."
    let deceiver = parse_oracle_text(
        "At the beginning of combat on your turn, reveal the top card of your library. If a creature card is revealed this way, you may have creatures you control other than this creature become copies of that card until end of turn. You may put that card on the bottom of your library.",
        "Deceiver of Form",
        &[],
        &["Creature".to_string()],
        &["Eldrazi".to_string()],
    );
    let dc = all_become_copies(&deceiver);
    assert_eq!(
        dc.len(),
        1,
        "Deceiver of Form's clause lowers to one BecomeCopy"
    );
    match &dc[0] {
        Effect::BecomeCopy { recipient, .. } => match recipient {
            engine::types::ability::CopyRecipient::Untargeted(TargetFilter::Typed(tf)) => assert!(
                tf.type_filters.contains(&TypeFilter::Creature)
                    && tf.controller == Some(ControllerRef::You),
                "recipient = other creatures you control: {tf:#?}"
            ),
            other => panic!("recipient must be a typed group: {other:#?}"),
        },
        other => panic!("expected BecomeCopy, got {other:#?}"),
    }
}

/// CR 111.10e: Casting Niko, Light of Hope (full verbatim DSK Oracle text,
/// printed `{2}{W}{U}` cost) and resolving its ETB trigger through public game
/// actions creates two colorless `Enchantment — Shard` tokens (not
/// `Artifact — Shard`). Proven end to end across two players:
/// - Opposing printed `{1}{R}` Shatter ("Destroy target artifact.") offers
///   control artifacts (Sol Ring and Thran Dynamo) while excluding both Shards;
/// - Opposing printed `{W}` Demystify ("Destroy target enchantment.") offers
///   both Shards (excluding non-enchantment Niko) and destroys one;
/// - Activating `{2}, Sacrifice this token: Scry 1, then draw a card.` on the
///   surviving Shard scries 1 and draws a card.
#[test]
fn niko_etb_creates_enchantment_shard_tokens_and_activates_scry_draw() {
    use engine::types::ability::TargetRef;
    use engine::types::card_type::CoreType;
    use engine::types::game_state::CastPaymentMode;
    use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};

    let full_oracle = format!(
        "When Niko enters, create two Shard tokens. (They're enchantments with \"{{2}}, Sacrifice this token: Scry 1, then draw a card.\")\n{NIKO_ABILITY}"
    );

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let island = scenario.add_card_to_library_top(P0, "Island");
    let plains = scenario.add_card_to_library_top(P0, "Plains");

    // Printed Niko, Light of Hope ({2}{W}{U}, 3/4 Legendary Creature).
    let niko = scenario
        .add_creature_to_hand_from_oracle(P0, "Niko, Light of Hope", 3, 4, &full_oracle)
        .as_legendary()
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::White, ManaCostShard::Blue],
        })
        .with_color(vec![ManaColor::White, ManaColor::Blue])
        .id();
    // Positive reach-guards for Shatter: two real artifacts on P0's battlefield
    // so Shatter always prompts TargetSelection (rather than auto-selecting a
    // sole candidate) even when Shards are excluded.
    let sol_ring = scenario
        .add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let thran_dynamo = scenario
        .add_artifact_from_oracle(P0, "Thran Dynamo", "{T}: Add {C}{C}{C}.")
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![],
        })
        .id();
    // Printed Shatter ({1}{R}, Red Instant) and Demystify ({W}, White Instant)
    // in P1's hand to discriminate Enchantment vs Artifact through live targeting.
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P1, "Shatter", true, "Destroy target artifact.")
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        })
        .with_color(vec![ManaColor::Red])
        .id();
    let demystify = scenario
        .add_spell_to_hand_from_oracle(P1, "Demystify", true, "Destroy target enchantment.")
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::White],
        })
        .with_color(vec![ManaColor::White])
        .id();

    // Exact mana: {2}{W}{U} for Niko + {2} for activating one Shard token.
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    // Exact mana: {1}{R} for Shatter + {W} for Demystify.
    scenario.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
        ],
    );

    let mut runner = scenario.build();

    // Cast Niko, Light of Hope through public actions and drain the stack
    // (creature spell + ETB trigger).
    let niko_card_id = runner.state().objects[&niko].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: niko,
            card_id: niko_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Niko, Light of Hope for {2}{W}{U} must succeed");
    for _ in 0..8 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty()
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority to resolve Niko and ETB must succeed");
    }
    assert!(
        runner.state().stack.is_empty(),
        "stack must drain after Niko and its ETB resolve"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        2,
        "casting Niko for {{2}}{{W}}{{U}} must leave exactly {{2}} in P0's pool"
    );

    let mut shard_ids: Vec<ObjectId> = runner
        .state()
        .objects
        .values()
        .filter(|obj| {
            obj.is_token
                && obj.zone == Zone::Battlefield
                && obj.controller == P0
                && obj.name == "Shard Token"
        })
        .map(|obj| obj.id)
        .collect();
    shard_ids.sort_by_key(|id| id.0);
    assert_eq!(
        shard_ids.len(),
        2,
        "Niko, Light of Hope's ETB must create two Shard tokens on the battlefield, got {shard_ids:?}"
    );

    for &shard_id in &shard_ids {
        let shard = runner
            .state()
            .objects
            .get(&shard_id)
            .expect("Shard token exists");
        assert_eq!(
            shard.card_types.core_types,
            vec![CoreType::Enchantment],
            "CR 111.10e: Shard token must be an Enchantment (not Artifact), got {:?}",
            shard.card_types.core_types
        );
        assert_eq!(
            shard.card_types.subtypes,
            vec!["Shard".to_string()],
            "CR 111.10e: Shard token must carry the Shard subtype"
        );
        assert!(
            shard.color.is_empty(),
            "CR 111.10e: Shard token is colorless"
        );
        assert_eq!(
            shard.power(Reader::Outside),
            None,
            "CR 111.10e: Shard token is a noncreature enchantment"
        );
        assert_eq!(
            shard.toughness(Reader::Outside),
            None,
            "CR 111.10e: Shard token is a noncreature enchantment"
        );
    }

    // 1) Artifact-only targeting check: pass priority to P1 and cast Shatter
    // ("Destroy target artifact."). Sol Ring and Thran Dynamo must be offered;
    // neither Shard may be a legal target.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passing priority to P1 for Shatter must succeed");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );

    let shatter_card_id = runner.state().objects[&shatter].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: shatter,
            card_id: shatter_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 starting to cast Shatter must succeed");
    let mut saw_shatter_targets = false;
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let legal = &target_slots[selection.current_slot].legal_targets;
                assert!(
                    legal.contains(&TargetRef::Object(sol_ring))
                        && legal.contains(&TargetRef::Object(thran_dynamo)),
                    "reach-guard: Shatter must offer Sol Ring and Thran Dynamo as legal artifact targets, got {legal:?}"
                );
                for &shard_id in &shard_ids {
                    assert!(
                        !legal.contains(&TargetRef::Object(shard_id)),
                        "CR 111.10e: Shatter (artifact-only) must not target Enchantment Shard token {shard_id:?}, got {legal:?}"
                    );
                }
                saw_shatter_targets = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(sol_ring)),
                    })
                    .expect("targeting Sol Ring with Shatter must succeed");
            }
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty() && saw_shatter_targets =>
            {
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority to resolve Shatter must succeed");
            }
            other => panic!("unexpected prompt while resolving Shatter: {other:?}"),
        }
    }
    assert!(saw_shatter_targets, "Shatter must prompt TargetSelection");
    assert!(
        !runner.state().battlefield.contains(&sol_ring),
        "Shatter must destroy Sol Ring"
    );

    // 2) Enchantment-only targeting check: pass priority to P1 and cast
    // Demystify ("Destroy target enchantment."). Both Shards must be offered
    // (while non-enchantment Niko is excluded), and Demystify destroys one.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passing priority to P1 for Demystify must succeed");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );

    let shard_to_destroy = shard_ids[0];
    let shard_to_sac = shard_ids[1];
    let demystify_card_id = runner.state().objects[&demystify].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: demystify,
            card_id: demystify_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 starting to cast Demystify must succeed");
    let mut saw_demystify_targets = false;
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let legal = &target_slots[selection.current_slot].legal_targets;
                for &shard_id in &shard_ids {
                    assert!(
                        legal.contains(&TargetRef::Object(shard_id)),
                        "CR 111.10e: Demystify (enchantment-only) must offer Shard token {shard_id:?}, got {legal:?}"
                    );
                }
                assert!(
                    !legal.contains(&TargetRef::Object(niko)),
                    "Demystify must not target non-enchantment Niko, got {legal:?}"
                );
                saw_demystify_targets = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(shard_to_destroy)),
                    })
                    .expect("targeting Shard token with Demystify must succeed");
            }
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty() && saw_demystify_targets =>
            {
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority to resolve Demystify must succeed");
            }
            other => panic!("unexpected prompt while resolving Demystify: {other:?}"),
        }
    }
    assert!(
        saw_demystify_targets,
        "Demystify must prompt TargetSelection"
    );
    assert!(
        !runner.state().battlefield.contains(&shard_to_destroy),
        "Demystify must destroy the targeted Shard enchantment token"
    );
    assert!(
        runner.state().battlefield.contains(&shard_to_sac),
        "untargeted Shard token must remain on the battlefield"
    );
    assert!(
        runner.state().players[P1.0 as usize].mana_pool.is_empty(),
        "casting printed {{1}}{{R}} Shatter and {{W}} Demystify must spend all of P1's mana"
    );

    // 3) Activate `{2}, Sacrifice this token: Scry 1, then draw a card.` on the
    // surviving Shard token.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    runner
        .act(GameAction::ActivateAbility {
            source_id: shard_to_sac,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CR 111.10e: Shard token's sacrifice ability must be activatable");

    let mut saw_scry = false;
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ScryChoice { player, cards, .. } => {
                assert_eq!(
                    player, P0,
                    "controller P0 must receive the ScryChoice prompt"
                );
                assert_eq!(
                    runner.state().players[P0.0 as usize].hand.len(),
                    hand_before,
                    "CR 111.10e: scry 1 must happen before drawing a card"
                );
                assert_eq!(
                    cards,
                    vec![plains],
                    "CR 111.10e: scry 1 must inspect the known top card (Plains)"
                );
                saw_scry = true;
                // Send Plains to the bottom so the subsequent draw must pull Island.
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("sending scried Plains to the bottom must succeed");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() && saw_scry => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must succeed");
            }
            other => panic!("unexpected prompt while resolving Shard ability: {other:?}"),
        }
    }
    assert!(saw_scry, "CR 111.10e: Shard ability must prompt Scry 1");
    assert!(
        runner.state().stack.is_empty(),
        "stack must drain after Shard ability resolves"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "engine must return to P0 priority after Shard ability resolves"
    );
    assert!(
        !runner.state().battlefield.contains(&shard_to_sac),
        "sacrificed Shard token must leave the battlefield"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before + 1,
        "CR 111.10e: Shard ability must draw a card after scrying 1"
    );
    assert!(
        runner.state().players[P0.0 as usize].hand.contains(&island),
        "CR 111.10e: bottoming Plains via scry 1 must cause Island to be drawn"
    );
    assert!(
        !runner.state().players[P0.0 as usize].hand.contains(&plains),
        "CR 111.10e: bottomed Plains must not be drawn"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize]
            .library
            .front()
            .copied(),
        Some(plains),
        "bottomed Plains must remain on P0's library"
    );
    assert!(
        runner.state().players[P0.0 as usize].mana_pool.is_empty(),
        "activating Shard's {{2}} ability must spend P0's remaining mana"
    );

    // Verify Niko Aris's verbatim KHM Oracle text (`create X Shard tokens` ETB
    // trigger and `[−1]: Create a Shard token.` loyalty ability) emits
    // `["Enchantment", "Shard"]`.
    let niko_aris_parsed = parse_oracle_text(
        "When Niko Aris enters, create X Shard tokens. (They're enchantments with \"{2}, Sacrifice this token: Scry 1, then draw a card.\")\n\
         [+1]: Up to one target creature you control can't be blocked this turn. Whenever that creature deals damage this turn, return it to its owner's hand.\n\
         [−1]: Niko Aris deals 2 damage to target tapped creature for each card you've drawn this turn.\n\
         [−1]: Create a Shard token.",
        "Niko Aris",
        &[],
        &["Legendary".into(), "Planeswalker".into()],
        &["Niko".into()],
    );
    let etb_types = niko_aris_parsed
        .triggers
        .iter()
        .find_map(|t| match t.execute.as_deref().map(|a| &*a.effect) {
            Some(Effect::Token { name, types, .. }) if name == "Shard" => Some(types.clone()),
            _ => None,
        })
        .expect("ETB trigger must produce a Shard token effect");
    assert_eq!(
        etb_types,
        vec!["Enchantment".to_string(), "Shard".to_string()]
    );
    let loyalty_types = niko_aris_parsed
        .abilities
        .iter()
        .find_map(|a| match &*a.effect {
            Effect::Token { name, types, .. } if name == "Shard" => Some(types.clone()),
            _ => None,
        })
        .expect("loyalty ability must produce a Shard token effect");
    assert_eq!(
        loyalty_types,
        vec!["Enchantment".to_string(), "Shard".to_string()]
    );

    // Verify Niko, Spark of Victory's verbatim Prismatic Pride (PUNK) playtest card text emits
    // `["Enchantment", "Shard"]` via the predefined-token registry.
    let niko_spark_parsed = parse_oracle_text(
        "When Niko enters, create X Shard tokens, where X is the number of other creatures you control. (They're enchantments with \"{2}, Sacrifice this token: Scry 1, then draw a card\")\n\
         {4}, {T}: Exile another target creature until target Shard leaves the battlefield. This ability costs 3 less to activate if it targets a creature you control.",
        "Niko, Spark of Victory",
        &[],
        &["Legendary".into(), "Creature".into()],
        &["Human".into(), "Wizard".into()],
    );
    let spark_etb_types = niko_spark_parsed
        .triggers
        .iter()
        .find_map(|t| match t.execute.as_deref().map(|a| &*a.effect) {
            Some(Effect::Token { name, types, .. }) if name == "Shard" => Some(types.clone()),
            _ => None,
        })
        .expect("Niko, Spark of Victory ETB trigger must produce a Shard token effect");
    assert_eq!(
        spark_etb_types,
        vec!["Enchantment".to_string(), "Shard".to_string()]
    );

    // Verify the retired census rows in `confirmed-misparses.toml` and the
    // refreshed integration fixture record for Niko, Light of Hope.
    let committed = engine::types::confirmed_misparse::ConfirmedMisparses::committed();
    assert!(
        !committed.is_empty(),
        "reach-guard: committed misparse census must load"
    );
    assert_eq!(
        committed.class_of("niko, light of hope"),
        None,
        "Niko, Light of Hope census row must be retired"
    );
    assert_eq!(
        committed.class_of("niko aris"),
        None,
        "Niko Aris census row must be retired"
    );
    let fixture = engine::database::CardDatabase::from_integration_fixture_cached()
        .expect("integration fixture must load");
    let fixture_face = fixture
        .get_face_by_name("niko, light of hope")
        .expect("Niko, Light of Hope must exist in integration fixture");
    assert_eq!(
        fixture_face.metadata.confirmed_misparse, None,
        "refreshed Niko, Light of Hope fixture must not carry a stale confirmed_misparse marker"
    );
    let fixture_etb_types = fixture_face
        .triggers
        .iter()
        .find_map(|t| match t.execute.as_deref().map(|a| &*a.effect) {
            Some(Effect::Token { name, types, .. }) if name == "Shard" => Some(types.clone()),
            _ => None,
        })
        .expect("fixture Niko, Light of Hope ETB trigger must produce a Shard token effect");
    assert_eq!(
        fixture_etb_types,
        vec!["Enchantment".to_string(), "Shard".to_string()],
        "CR 111.10e: fixture Niko, Light of Hope must emit Enchantment — Shard"
    );
}
