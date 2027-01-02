//! See the Truth cast-origin DigAlt + the copy-ruling discriminator.
//!
//! CARD TEXT (See the Truth, {1}{U} sorcery, Scryfall-verified):
//! "Look at the top three cards of your library. Put one of those cards into
//! your hand and the rest on the bottom of your library in any order. If this
//! spell was cast from anywhere other than your hand, put each of those cards
//! into your hand instead."
//!
//! Before this change the cast-origin condition was seen, then dropped into an
//! unconditional keep-all second keep: every cast raised a keep-1 prompt
//! followed by a phantom keep-all prompt.
//!
//! Bearing rulings (MTGJSON, read-only):
//!   * Copy: "If an effect copies See the Truth while it's on the stack, the
//!     copy wasn't cast at all, so you only get one of the cards it has you
//!     look at." — the And-wrap discriminator (`ST-copy`).
//!   * Permission: "See the Truth doesn't give you permission to cast it from
//!     a zone other than your hand. You'll need to find another way to do
//!     so." — the printed "another way" is Lier, Disciple of the Drowned
//!     ("Spells can't be countered. Each instant and sorcery card in your
//!     graveyard has flashback. The flashback cost is equal to that card's
//!     mana cost."), whose grant gives See the Truth flashback in the
//!     graveyard: an alternative cost applied from another effect (CR 118.9)
//!     that lets it be cast from the graveyard (CR 702.34a) — the non-hand
//!     vehicle (`ST-nonhand (Lier)`).

use engine::ai_support::legal_actions;
use engine::game::keywords::effective_keyword_instances;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, CastingVariant, StackEntryKind, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text — a paraphrase can take a different parser branch and
/// go green while the real card stays broken.
const SEE_THE_TRUTH: &str = "Look at the top three cards of your library. Put one of those cards into your hand and the rest on the bottom of your library in any order. If this spell was cast from anywhere other than your hand, put each of those cards into your hand instead.";

/// Real Lier, Disciple of the Drowned, verbatim (Scryfall-verified).
const LIER: &str = "Spells can't be countered.\nEach instant and sorcery card in your graveyard has flashback. The flashback cost is equal to that card's mana cost.";

/// Real Murder, verbatim (Scryfall-verified).
const MURDER: &str = "Destroy target creature.";

/// Real Twincast, verbatim (Scryfall-verified).
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";

fn see_the_truth_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 1,
    }
}

fn add_mana(runner: &mut GameRunner, ty: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(ty, ObjectId(0), false, vec![]);
        runner.state_mut().players[0].mana_pool.add(unit);
    }
}

/// Put a plain creature card into P0's library. `create_object` appends to
/// the library's back, so the first-added card is the top of the library.
fn add_library_creature(runner: &mut GameRunner, name: &str) -> ObjectId {
    let card_id = CardId(runner.state().next_object_id);
    let id = create_object(
        runner.state_mut(),
        card_id,
        P0,
        name.to_string(),
        Zone::Library,
    );
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Creature);
    id
}

/// Lier on P0's battlefield, staged from its verbatim text with its printed
/// characteristics.
fn lier(s: &mut GameScenario) -> ObjectId {
    s.add_creature(P0, "Lier, Disciple of the Drowned", 3, 4)
        .as_legendary()
        .with_subtypes(vec!["Human", "Wizard"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 3,
        })
        .from_oracle_text(LIER)
        .id()
}

/// See the Truth in P0's graveyard. The mana cost is set before the text and
/// is load-bearing: Lier's flashback cost equals it.
fn see_the_truth_in_graveyard(s: &mut GameScenario) -> ObjectId {
    s.add_spell_to_graveyard(P0, "See the Truth", false)
        .with_mana_cost(see_the_truth_cost())
        .from_oracle_text(SEE_THE_TRUTH)
        .id()
}

/// How many `CastSpell` offers for `card` the legal-action set holds.
fn casts_offered(r: &GameRunner, card: ObjectId) -> usize {
    legal_actions(r.state())
        .into_iter()
        .filter(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == card))
        .count()
}

/// The Priority-empty halt: no second DigChoice, no DigBottomOrder, and the
/// stack is empty — the spell fully resolved.
fn assert_priority_empty(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected a Priority halt (no second DigChoice, no DigBottomOrder), got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "the stack must be empty at the Priority halt"
    );
}

/// CR 608.2c + CR 401.4: a hand cast takes the base branch — keep-1 prompt,
/// select 1, order the other 2 on the bottom, Priority-empty. THE REGRESSION
/// ASSERTION is the halt: pre-fix a phantom keep-all second prompt followed
/// the keep-1 prompt.
#[test]
fn see_the_truth_hand_cast_keeps_one_and_bottoms_two() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "See the Truth", false, SEE_THE_TRUTH);
    builder.with_mana_cost(see_the_truth_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    for index in 0..3 {
        add_library_creature(&mut runner, &format!("Look{index}"));
    }
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");
    add_mana(&mut runner, ManaType::Blue, 2);

    let outcome = runner.cast(spell_id).resolve();
    let looked_at = match outcome.final_waiting_for() {
        WaitingFor::DigChoice {
            player,
            cards,
            keep_count,
            kept_destination,
            up_to,
            selectable_cards,
            ..
        } => {
            assert_eq!(*player, P0, "P0 looks and chooses");
            assert_eq!(cards.len(), 3, "look at the top three cards");
            assert_eq!(*keep_count, 1, "a hand cast takes the keep-1 base branch");
            assert!(!up_to, "the base keep is exact, not optional");
            assert_eq!(*kept_destination, Some(Zone::Hand));
            assert_eq!(
                selectable_cards.len(),
                3,
                "the unfiltered keep offers every looked-at card"
            );
            assert!(
                !cards.contains(&sentinel),
                "the sentinel sits below the looked-at window"
            );
            cards.clone()
        }
        other => panic!("expected DigChoice, got {other:?}"),
    };
    let kept = looked_at[0];
    runner
        .act(GameAction::SelectCards { cards: vec![kept] })
        .expect("keeping one of three must be accepted");
    let order = vec![looked_at[2], looked_at[1]];
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::DigBottomOrder { player: P0, cards, .. } if *cards == looked_at[1..])
    );
    runner
        .act(GameAction::SelectCards {
            cards: order.clone(),
        })
        .expect("the other two go to the bottom in this order");

    assert_priority_empty(&runner);
    runner.advance_until_stack_empty();

    let st = runner.state();
    assert_eq!(
        st.objects[&kept].zone,
        Zone::Hand,
        "the kept card is in hand"
    );
    let unkept: Vec<ObjectId> = looked_at.iter().copied().filter(|id| *id != kept).collect();
    assert_eq!(unkept.len(), 2);
    for id in &unkept {
        assert_eq!(
            st.objects[id].zone,
            Zone::Library,
            "unkept card {id:?} is back in the library"
        );
    }
    // The two unkept cards are the bottom two of the library, in the chosen order.
    let library: Vec<ObjectId> = st.players[0].library.iter().copied().collect();
    assert_eq!(library.len(), 3, "two bottomed plus the sentinel");
    assert_eq!(
        library[1..],
        order[..],
        "the bottom two are the unkept cards in the chosen order"
    );
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
}

/// CR 702.34a + CR 118.9 + CR 601.2a + CR 608.2c: Lier's grant gives See the
/// Truth flashback in P0's graveyard at a cost equal to its mana cost; cast
/// that way it was cast from the graveyard, so it takes the alternative
/// branch — keep-all covers the whole looked-at pile, so the engine resolves
/// directly with NO DigChoice prompt: all 3 to hand, empty rest,
/// Priority-empty, and the granted flashback exiles the spell. DISCRIMINATION:
/// pre-fix this raised a keep-1 prompt plus a phantom second prompt, so
/// resolve() halted at DigChoice — the Priority-halt assert fails pre-fix,
/// and hand_drawn was 0 pre-fix.
#[test]
fn see_the_truth_graveyard_flashback_cast_keeps_all_three() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    lier(&mut scenario);
    let spell_id = see_the_truth_in_graveyard(&mut scenario);
    let mut runner = scenario.build();

    for index in 0..3 {
        add_library_creature(&mut runner, &format!("Look{index}"));
    }
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");
    add_mana(&mut runner, ManaType::Blue, 2);

    // Reach-guards: Lier's grant is the card's only flashback, and it yields
    // exactly one graveyard cast offer.
    assert_eq!(
        effective_keyword_instances(runner.state(), spell_id, KeywordKind::Flashback).len(),
        1,
        "Lier's grant is the only flashback (See the Truth prints none)"
    );
    assert_eq!(casts_offered(&runner, spell_id), 1);

    // One option, so no casting-variant menu appears.
    let commit = runner.cast(spell_id).commit();
    let st = commit.state();
    assert!(
        st.stack.iter().any(|entry| entry.id == spell_id
            && matches!(
                entry.kind,
                StackEntryKind::Spell {
                    casting_variant: CastingVariant::Flashback,
                    ..
                }
            )),
        "See the Truth is on the stack, cast using flashback"
    );
    // CR 601.2a: the card moved from the graveyard to the stack.
    assert_eq!(st.objects[&spell_id].cast_from_zone, Some(Zone::Graveyard));
    assert_eq!(
        st.players[0].mana_pool.units().count(),
        0,
        "{{1}}{{U}} was paid from the UU staged"
    );
    let outcome = commit.resolve();
    // A keep-3-of-3 resolves WITHOUT any DigChoice prompt: the engine
    // correctly skips selection when keep-all covers the whole pile (no
    // choice exists). DISCRIMINATION: pre-fix this raised a keep-1 prompt
    // plus a phantom second prompt, so resolve() halted at DigChoice — the
    // Priority-halt assert below fails pre-fix, and hand_drawn was 0 pre-fix.
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "expected direct resolution to a Priority halt (no DigChoice when keep-all covers the pile), got {:?}",
        outcome.final_waiting_for()
    );
    assert_priority_empty(&runner);
    outcome.assert_hand_drawn(P0, 3);
    runner.advance_until_stack_empty();

    let st = runner.state();
    // The hand started empty (the spell was cast from the graveyard), so the
    // three cards now in hand are exactly the looked-at pile.
    let hand: Vec<ObjectId> = st.players[0].hand.iter().copied().collect();
    assert_eq!(hand.len(), 3, "all three looked-at cards are in hand");
    assert!(
        !hand.contains(&sentinel),
        "the sentinel sits below the looked-at window"
    );
    for id in &hand {
        assert_eq!(
            st.objects[id].zone,
            Zone::Hand,
            "looked-at card {id:?} is in hand"
        );
    }
    let library: Vec<ObjectId> = st.players[0].library.iter().copied().collect();
    assert_eq!(
        library,
        vec![sentinel],
        "the rest is empty — only the sentinel remains"
    );
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
    assert_eq!(
        st.objects[&spell_id].zone,
        Zone::Exile,
        "the granted flashback exiles the spell (CR 702.34a)"
    );
}

/// CR 601.3 + CR 702.34a: permission is needed only to begin the cast, and
/// the exile keys on the flashback cost having been paid. Lier's ruling: "A
/// spell cast using flashback will always be exiled afterward, whether it
/// resolves, is countered, or leaves the stack in some other way." So Murder
/// destroying Lier in response changes nothing: all three to hand, empty
/// rest, See the Truth exiled.
#[test]
fn see_the_truth_keeps_all_three_after_lier_leaves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lier_id = lier(&mut scenario);
    let spell_id = see_the_truth_in_graveyard(&mut scenario);
    let murder = scenario
        .add_spell_to_hand(P1, "Murder", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 1,
        })
        .from_oracle_text(MURDER)
        .id();
    scenario.with_mana_pool(
        P1,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    for index in 0..3 {
        add_library_creature(&mut runner, &format!("Look{index}"));
    }
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");
    add_mana(&mut runner, ManaType::Blue, 2);

    let mut commit = runner.cast(spell_id).commit();
    commit
        .act(GameAction::PassPriority)
        .expect("P0 passes priority with See the Truth on the stack");
    let murder_commit = commit.cast(murder).target_object(lier_id).commit();
    // Ordering proof: Murder is on top, so Lier leaves before See the Truth
    // resolves.
    let stack = &murder_commit.state().stack;
    assert_eq!(stack.len(), 2, "See the Truth and Murder are on the stack");
    assert_eq!(
        stack.back().map(|entry| entry.id),
        Some(murder),
        "Murder is on top of the stack"
    );
    murder_commit.resolve();
    runner.advance_until_stack_empty();

    let st = runner.state();
    assert_eq!(
        st.objects[&lier_id].zone,
        Zone::Graveyard,
        "Murder destroyed Lier"
    );
    assert_priority_empty(&runner);
    let hand: Vec<ObjectId> = st.players[0].hand.iter().copied().collect();
    assert_eq!(hand.len(), 3, "all three looked-at cards are in hand");
    assert!(
        !hand.contains(&sentinel),
        "the sentinel sits below the looked-at window"
    );
    let library: Vec<ObjectId> = st.players[0].library.iter().copied().collect();
    assert_eq!(
        library,
        vec![sentinel],
        "the rest is empty — only the sentinel remains"
    );
    assert_eq!(
        st.objects[&spell_id].zone,
        Zone::Exile,
        "the granted flashback still exiles the spell after Lier left (CR 702.34a)"
    );
}

/// CR 601.3 + CR 117.1a: the permission ruling says See the Truth gives no
/// non-hand permission, so without Lier there is no graveyard cast. Lier's
/// timing ruling: "You must still follow any timing restrictions and
/// permissions, including those based on the card's type. For instance, you
/// can cast a sorcery using flashback only when you could normally cast a
/// sorcery." So with Lier outside a main phase the grant is live but there is
/// no cast. The paired positive is
/// `see_the_truth_graveyard_flashback_cast_keeps_all_three`'s
/// `casts_offered == 1` at PreCombatMain with the same pool.
#[test]
fn see_the_truth_graveyard_cast_needs_lier_at_sorcery_timing() {
    // Board A: PreCombatMain, no Lier.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell_id = see_the_truth_in_graveyard(&mut scenario);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Blue, 2);
    assert!(
        effective_keyword_instances(runner.state(), spell_id, KeywordKind::Flashback).is_empty(),
        "without Lier See the Truth has no flashback"
    );
    assert_eq!(
        casts_offered(&runner, spell_id),
        0,
        "without Lier there is no graveyard cast"
    );

    // Board B: BeginCombat, with Lier.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::BeginCombat);
    lier(&mut scenario);
    let spell_id = see_the_truth_in_graveyard(&mut scenario);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Blue, 2);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach-guard: P0, See the Truth's controller, has priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        effective_keyword_instances(runner.state(), spell_id, KeywordKind::Flashback).len(),
        1,
        "Lier's grant is live outside the main phase"
    );
    assert_eq!(
        casts_offered(&runner, spell_id),
        0,
        "a sorcery can't be cast using flashback outside a main phase"
    );
}

/// CR 601.2a + CR 707.10 (copy ruling): a stack copy of See the Truth wasn't
/// cast at all, so each resolution — the copy's first, then the original's —
/// raises its own keep-1 base prompt (+1 hand, then +1 more). THE
/// REGRESSION ASSERTION is the And-wrap discriminator: a bare-`Not` encoding
/// lets the copy take the alt branch (hand+3 after the copy instead of +1).
#[test]
fn see_the_truth_copy_resolves_base_keep_per_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let mut st = scenario.add_spell_to_hand_from_oracle(P0, "See the Truth", false, SEE_THE_TRUTH);
    st.with_mana_cost(ManaCost::generic(0));
    let see_the_truth = st.id();

    let mut tw = scenario.add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST);
    tw.with_mana_cost(ManaCost::generic(0));
    let twincast = tw.id();

    let mut runner = scenario.build();

    for index in 0..3 {
        add_library_creature(&mut runner, &format!("Look{index}"));
    }
    add_library_creature(&mut runner, "Deep Sentinel");

    // Cast See the Truth from hand (no targets) — it commits to the stack.
    let st_card = runner.state().objects[&see_the_truth].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: see_the_truth,
            card_id: st_card,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast See the Truth from hand");
    assert!(
        runner.state().stack.iter().any(|e| e.id == see_the_truth),
        "reach-guard: See the Truth is on the stack, castable by Twincast"
    );

    // Cast Twincast targeting the See the Truth spell on the stack.
    let tw_card = runner.state().objects[&twincast].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: twincast,
            card_id: tw_card,
            targets: vec![see_the_truth],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Twincast targeting See the Truth");
    if let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(see_the_truth)],
            })
            .expect("target See the Truth with Twincast");
    }

    // Resolve Twincast (makes the copy), then the copy, then the original —
    // answering each resolution's own DigChoice explicitly.
    let mut dig_prompts = 0;
    let mut hand_sizes = vec![runner.state().players[0].hand.len()];
    assert_eq!(
        hand_sizes[0], 0,
        "reach-guard: both spells left the hand when cast"
    );
    for _ in 0..200 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::CopyRetarget { .. } => {
                runner
                    .act(GameAction::KeepAllCopyTargets)
                    .expect("keep the copy's original targets (See the Truth has none)");
            }
            WaitingFor::DigChoice {
                cards,
                keep_count,
                kept_destination,
                up_to,
                selectable_cards,
                ..
            } => {
                assert_eq!(
                    keep_count, 1,
                    "each resolution keeps exactly 1 (copy ruling: the copy takes the base branch)"
                );
                assert!(!up_to, "the base keep is exact");
                assert_eq!(kept_destination, Some(Zone::Hand));
                assert_eq!(cards.len(), 3, "each resolution looks at three");
                assert_eq!(selectable_cards.len(), 3);
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![cards[0]],
                    })
                    .expect("answering the keep must be accepted");
                dig_prompts += 1;
                hand_sizes.push(runner.state().players[0].hand.len());
            }
            WaitingFor::DigBottomOrder { cards, .. } => {
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("order the other two on the bottom");
            }
            other => panic!("unexpected prompt while resolving the copy: {other:?}"),
        }
    }
    assert_eq!(
        dig_prompts, 2,
        "the copy and the original each raise one keep prompt"
    );
    assert_eq!(hand_sizes.len(), 3);
    assert_eq!(
        hand_sizes[1] - hand_sizes[0],
        1,
        "the copy kept exactly 1 (bare-Not revert: the copy takes alt, +3)"
    );
    assert_eq!(
        hand_sizes[2] - hand_sizes[1],
        1,
        "the original kept 1 more (branch independence)"
    );
    assert_priority_empty(&runner);
}
