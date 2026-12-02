//! Wakanda Forever! double-keep dig + Elspeth Resplendent shield-counter dig.
//!
//! CARD TEXT (Wakanda Forever!, {4}{G}{G} sorcery, Scryfall-verified):
//! "Reveal the top six cards of your library. You may put a permanent card
//! from among them onto the battlefield with an indestructible counter on it.
//! You may put a permanent card from among them into your hand. Put the rest
//! into your graveyard."
//!
//! Before this change BOTH halves of the first keep were SILENTLY dropped —
//! the card parsed to `Dig { destination: Hand, keep_count: 1 }` (the second
//! keep overwrote the first) with no entry counter and no
//! `Effect::Unimplemented` or parse warning to show for it.
//!
//! The capability is composed of shipped building blocks:
//!   * `Effect::Dig.enter_with_counters` (CR 122.6 + CR 614.1c) carries the
//!     keep clause's "with ... counter(s) on it" tail, resolved at apply time
//!     like the ChangeZone twin.
//!   * `Effect::Dig.second_keep` (CR 701.20e + CR 608.2c) carries the second
//!     from-among selection; the kept delivery's completion raises a second
//!     `DigChoice` over the remainder instead of routing rest, mirroring how
//!     the Telling Time-class rest split parks its follow-up prompt.
//!
//! Elspeth Resplendent's -3 ("... onto the battlefield with a shield counter
//! on it") is the same counter class with a single keep, and is pinned here
//! too.
//!
//! Pacifism (Enchantment — Aura, Scryfall-verified): "Enchant creature" /
//! "Enchanted creature can't attack or block." The paused-entry regression
//! keeps a Pacifism-shaped Aura (Enchantment core + Aura subtype +
//! Enchant(creature) keyword) so the first keep pauses on a CR 303.4f
//! attachment choice while a second keep is still pending.

use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::build_oracle_face;
use engine::game::coverage::card_face_gaps;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::zones::create_object;
use engine::types::ability::{TargetFilter, TargetRef, TypedFilter};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text — a paraphrase can take a different parser branch and
/// go green while the real card stays broken.
const WAKANDA_ORACLE: &str = "Reveal the top six cards of your library. You may put a permanent card from among them onto the battlefield with an indestructible counter on it. You may put a permanent card from among them into your hand. Put the rest into your graveyard.";

/// Verbatim -3 line only, so `ability_index == 0` is unambiguous.
const ELSPETH_MINUS_THREE: &str = "[\u{2212}3]: Look at the top seven cards of your library. You may put a permanent card with mana value 3 or less from among them onto the battlefield with a shield counter on it. Put the rest on the bottom of your library in a random order.";

fn wakanda_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        generic: 4,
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

fn counters_of(runner: &GameRunner, id: ObjectId) -> std::collections::HashMap<CounterType, u32> {
    runner.state().objects[&id].counters.clone()
}

/// Put a Pacifism-shaped Aura card into P0's library: Enchantment core, Aura
/// subtype, and an Enchant(creature) keyword (the dig_rest_pile recipe).
/// CR 303.4f: with two legal hosts this Aura's battlefield entry pauses for
/// an attachment choice.
fn add_library_aura(runner: &mut GameRunner, name: &str) -> ObjectId {
    let card_id = CardId(runner.state().next_object_id);
    let id = create_object(
        runner.state_mut(),
        card_id,
        P0,
        name.to_string(),
        Zone::Library,
    );
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types = vec![CoreType::Enchantment];
    obj.card_types.subtypes = vec!["Aura".to_string()];
    obj.keywords.push(Keyword::Enchant(TargetFilter::Typed(
        TypedFilter::creature(),
    )));
    id
}

/// Put a textless sorcery card into P0's library. A nonpermanent in the pile
/// proves filter integrity on both prompts (it must be unselectable and its
/// submit rejected twice). Synthetic filler, exempt from the verbatim-Oracle
/// rule: nearest class is every sorcery, and no printed text is exercised.
fn add_library_sorcery(runner: &mut GameRunner) -> ObjectId {
    let card_id = CardId(runner.state().next_object_id);
    let id = create_object(
        runner.state_mut(),
        card_id,
        P0,
        "Sorcery Filler".to_string(),
        Zone::Library,
    );
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types = vec![CoreType::Sorcery];
    id
}

/// Shared paused-entry setup: P0 casts printed Wakanda Forever!, keeps the
/// Pacifism Aura to the battlefield, pauses on the CR 303.4f attachment
/// choice, and answers it — returning with the second `DigChoice` raised.
struct PausedAuraSetup {
    runner: GameRunner,
    aura: ObjectId,
    creatures: Vec<ObjectId>,
    sorcery: ObjectId,
    sentinel: ObjectId,
    host_a: ObjectId,
    host_b: ObjectId,
}

fn setup_paused_aura_keep() -> PausedAuraSetup {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Two hosts P0 controls — both legal for the kept Aura, so CR 303.4f
    // forces a genuine attachment choice (a single host would auto-attach
    // past the seam; zero hosts would strand the Aura per CR 303.4g).
    let host_a = scenario.add_creature(P0, "Host A", 2, 2).id();
    let host_b = scenario.add_creature(P0, "Host B", 2, 2).id();
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Wakanda Forever!", false, WAKANDA_ORACLE);
    builder.with_mana_cost(wakanda_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    // `create_object` appends to the library's back, so the first-added card
    // is the top: the window is [Pacifism, 4 creatures, sorcery].
    let aura = add_library_aura(&mut runner, "Pacifism");
    let mut creatures = Vec::new();
    for index in 0..4 {
        creatures.push(add_library_creature(&mut runner, &format!("Look{index}")));
    }
    let sorcery = add_library_sorcery(&mut runner);
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");
    add_mana(&mut runner, ManaType::Green, 6);

    let outcome = runner.cast(spell_id).resolve();

    // Stage 1: the first keep prompt over all six window cards.
    match outcome.final_waiting_for() {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            kept_destination,
            up_to,
            selectable_cards,
            ..
        } => {
            assert_eq!(cards.len(), 6, "reveal the top six cards");
            assert_eq!(*keep_count, 1);
            assert!(up_to, "the battlefield keep is optional");
            assert_eq!(
                *kept_destination,
                Some(Zone::Battlefield),
                "first keep routes to the battlefield"
            );
            assert!(
                !cards.contains(&sentinel),
                "the sentinel sits below the looked-at window"
            );
            assert!(
                selectable_cards.contains(&aura),
                "the Aura is selectable for the permanent keep"
            );
            assert!(
                creatures.iter().all(|id| selectable_cards.contains(id)),
                "every creature is selectable for the permanent keep"
            );
            assert!(
                !selectable_cards.contains(&sorcery),
                "the sorcery fails the permanent filter on the first prompt"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }

    // Hostile: submitting the nonpermanent through the first prompt is
    // rejected, and the rejection is atomic — the prompt is unchanged.
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![sorcery],
            })
            .is_err(),
        "a sorcery submit through the permanent-filtered prompt must be rejected"
    );
    match &runner.state().waiting_for {
        WaitingFor::DigChoice { cards, .. } => {
            assert_eq!(
                cards.len(),
                6,
                "the rejected submit leaves the first prompt unchanged"
            );
        }
        other => panic!("expected the first DigChoice to survive rejection, got {other:?}"),
    }

    runner
        .act(GameAction::SelectCards { cards: vec![aura] })
        .expect("keeping the Aura must be accepted");

    // Stage 2: CR 303.4f — the kept Aura's entry pauses for an attachment
    // choice over exactly the two staged hosts.
    match &runner.state().waiting_for {
        WaitingFor::ReturnAsAuraTarget { legal_targets, .. } => {
            assert_eq!(
                legal_targets.len(),
                2,
                "exactly the two staged hosts are legal, got {legal_targets:?}"
            );
            assert!(
                legal_targets.contains(&TargetRef::Object(host_a))
                    && legal_targets.contains(&TargetRef::Object(host_b)),
                "both hosts are offered, got {legal_targets:?}"
            );
        }
        other => panic!("expected a CR 303.4f attachment pause, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(host_a)),
        })
        .expect("answering the attachment choice must be accepted");

    PausedAuraSetup {
        runner,
        aura,
        creatures,
        sorcery,
        sentinel,
        host_a,
        host_b,
    }
}

/// CR 701.20a + CR 608.2c + CR 122.6: the full double-keep flow — first keep
/// to the battlefield WITH its indestructible counter, second keep to hand,
/// rest to graveyard. THE REGRESSION ASSERTION is the second prompt: before
/// the fix the first keep was overwritten, no second prompt was ever raised,
/// and the counter was dropped.
#[test]
fn wakanda_forever_routes_battlefield_hand_and_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Wakanda Forever!", false, WAKANDA_ORACLE);
    builder.with_mana_cost(wakanda_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    for index in 0..6 {
        add_library_creature(&mut runner, &format!("Look{index}"));
    }
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");
    add_mana(&mut runner, ManaType::Green, 6);

    let outcome = runner.cast(spell_id).resolve();

    // Stage 1: keep one permanent to the battlefield.
    let looked_at = match outcome.final_waiting_for() {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            kept_destination,
            up_to,
            ..
        } => {
            assert_eq!(cards.len(), 6, "reveal the top six cards");
            assert_eq!(*keep_count, 1);
            assert!(up_to, "the battlefield keep is optional");
            assert_eq!(
                *kept_destination,
                Some(Zone::Battlefield),
                "first keep routes to the battlefield"
            );
            assert!(
                !cards.contains(&sentinel),
                "the sentinel sits below the looked-at window"
            );
            cards.clone()
        }
        other => panic!("expected DigChoice, got {other:?}"),
    };
    let to_battlefield = looked_at[0];
    let to_hand = looked_at[1];

    runner
        .act(GameAction::SelectCards {
            cards: vec![to_battlefield],
        })
        .expect("keeping one of six must be accepted");

    // Stage 2: a SECOND prompt over the remainder — this is what the old
    // overwrite parse never raised.
    let remainder = match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            kept_destination,
            up_to,
            selectable_cards,
            ..
        } => {
            assert_eq!(*keep_count, 1);
            assert!(up_to, "the hand keep is optional");
            assert_eq!(
                *kept_destination,
                Some(Zone::Hand),
                "second keep routes to hand"
            );
            assert_eq!(cards.len(), 5, "the remainder is the five unkept cards");
            assert!(
                !cards.contains(&to_battlefield),
                "the first keep left the remainder"
            );
            assert!(
                selectable_cards.contains(&to_hand),
                "a permanent remainder card is selectable for the hand keep"
            );
            cards.clone()
        }
        other => panic!("expected a second DigChoice after the first keep, got {other:?}"),
    };
    assert_eq!(
        runner.state().objects[&to_battlefield].zone,
        Zone::Battlefield,
        "the first keep already entered"
    );

    runner
        .act(GameAction::SelectCards {
            cards: vec![to_hand],
        })
        .expect("keeping one of five must be accepted");
    runner.advance_until_stack_empty();

    // Final zones.
    let st = runner.state();
    assert_eq!(
        st.objects[&to_battlefield].zone,
        Zone::Battlefield,
        "battlefield keep is on the battlefield"
    );
    assert_eq!(
        st.objects[&to_hand].zone,
        Zone::Hand,
        "hand keep is in hand"
    );
    for id in remainder.iter().filter(|id| **id != to_hand) {
        assert_eq!(
            st.objects[id].zone,
            Zone::Graveyard,
            "every other revealed card is in the graveyard"
        );
    }
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );

    // The indestructible counter landed on the battlefield keep and grants
    // the keyword through layers.
    let counters = counters_of(&runner, to_battlefield);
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

/// CR 608.2d: both keeps are "you may" — declining both sends all six to the
/// graveyard. The second prompt is still raised after a declined first keep:
/// the two selections are independent, not conditional on each other.
#[test]
fn wakanda_forever_declining_both_keeps_mills_all_six() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Wakanda Forever!", false, WAKANDA_ORACLE);
    builder.with_mana_cost(wakanda_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    let mut looked = Vec::new();
    for index in 0..6 {
        looked.push(add_library_creature(&mut runner, &format!("Look{index}")));
    }
    add_mana(&mut runner, ManaType::Green, 6);

    let outcome = runner.cast(spell_id).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::DigChoice { .. }),
        "expected the first keep prompt"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining the battlefield keep must be accepted");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::DigChoice {
                kept_destination: Some(Zone::Hand),
                ..
            }
        ),
        "the hand keep is still offered after declining the first"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining the hand keep must be accepted");
    runner.advance_until_stack_empty();

    for id in &looked {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Graveyard,
            "a twice-declined dig mills every revealed card"
        );
    }
    assert!(
        runner
            .state()
            .battlefield
            .iter()
            .all(|id| !runner.state().objects[id].name.starts_with("Look")),
        "nothing entered the battlefield"
    );
}

/// CR 701.20e + CR 122.6: Elspeth Resplendent's -3 keeps a permanent to the
/// battlefield WITH its shield counter (same counter class as Wakanda's
/// first keep, single keep, private look, rest to library bottom). The
/// MV-3-or-less filter is reach-guarded by an over-costed card that must
/// not be selectable.
#[test]
fn elspeth_minus_three_keep_enters_with_shield_counter() {
    const ELSPETH: &str = "Elspeth Resplendent";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elspeth = scenario
        .add_planeswalker_from_oracle(P0, ELSPETH, "Elspeth", 5, ELSPETH_MINUS_THREE)
        .id();
    let mut runner = scenario.build();

    let mut cheap = Vec::new();
    for index in 0..6 {
        cheap.push(add_library_creature(&mut runner, &format!("Cheap{index}")));
    }
    // Over the MV-3 filter: must be offered no selection.
    let expensive = add_library_creature(&mut runner, "Expensive");
    runner
        .state_mut()
        .objects
        .get_mut(&expensive)
        .unwrap()
        .mana_cost = ManaCost::generic(5);

    runner
        .act(GameAction::ActivateAbility {
            source_id: elspeth,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("the -3 is activatable");
    // AsSorcery loyalty ability: pass priority until it resolves into the dig.
    for _ in 0..8 {
        if matches!(runner.state().waiting_for, WaitingFor::DigChoice { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority must succeed");
    }
    let looked_at = match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            kept_destination,
            selectable_cards,
            ..
        } => {
            assert_eq!(cards.len(), 7, "look at the top seven cards");
            assert_eq!(*keep_count, 1);
            assert_eq!(*kept_destination, Some(Zone::Battlefield));
            assert!(
                !selectable_cards.contains(&expensive),
                "the MV-5 card fails the MV-3-or-less filter"
            );
            assert!(
                selectable_cards.iter().any(|id| cheap.contains(id)),
                "cheap permanents are selectable"
            );
            cards.clone()
        }
        other => panic!("expected DigChoice, got {other:?}"),
    };
    let kept = *looked_at
        .iter()
        .find(|id| cheap.contains(id))
        .expect("a cheap card to keep");
    runner
        .act(GameAction::SelectCards { cards: vec![kept] })
        .expect("keeping one of seven must be accepted");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&kept].zone,
        Zone::Battlefield,
        "the kept permanent entered the battlefield"
    );
    let counters = counters_of(&runner, kept);
    assert_eq!(
        counters.get(&CounterType::Shield),
        Some(&1),
        "one shield counter, got {counters:?}"
    );
    // Rest: all six unkept cards (including the over-costed one) on the
    // library bottom in a random order — assert the set, not the order.
    let library: Vec<ObjectId> = runner.state().players[0].library.iter().copied().collect();
    assert_eq!(library.len(), 6, "six unkept cards return to the library");
    for id in looked_at.iter().filter(|id| **id != kept) {
        assert!(
            library.contains(id),
            "unkept card {id:?} is back in the library"
        );
        assert_eq!(runner.state().objects[id].zone, Zone::Library);
    }
}

fn export_face(
    key: &str,
    name: &str,
    text: &str,
    type_line: &str,
) -> engine::types::card::CardFace {
    let card: AtomicCard = serde_json::from_value(serde_json::json!({
        "name": name,
        "text": text,
        "type": type_line,
        "types": type_line.split(" — ").next().unwrap().split_whitespace().collect::<Vec<_>>(),
        "subtypes": [],
        "supertypes": [],
        "keywords": [],
        "colors": [],
        "colorIdentity": [],
        "layout": "normal",
        "manaValue": 0.0,
        "identifiers": { "scryfallOracleId": "00000000-0000-0000-0000-000000000000" },
    }))
    .unwrap();
    let mut face = build_oracle_face(&card, None);
    // Production stamp step: the committed census no longer lists either card.
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(key), None, "{key} has no census row");
    committed.stamp_all([(key, &mut face)]);
    face
}

/// Both fixed cards report zero coverage gaps through the full production
/// path (synthesis + census stamp + every coverage check) — the deck-builder
/// "Unsupported" flag is gone for them, honestly.
#[test]
fn wakanda_and_elspeth_report_no_coverage_gaps() {
    let wakanda = export_face(
        "wakanda forever!",
        "Wakanda Forever!",
        WAKANDA_ORACLE,
        "Sorcery",
    );
    assert!(
        card_face_gaps(&wakanda).is_empty(),
        "wakanda gaps: {:?}",
        card_face_gaps(&wakanda)
    );

    let elspeth = export_face(
        "elspeth resplendent",
        "Elspeth Resplendent",
        ELSPETH_MINUS_THREE,
        "Planeswalker",
    );
    assert!(
        card_face_gaps(&elspeth).is_empty(),
        "elspeth gaps: {:?}",
        card_face_gaps(&elspeth)
    );
}

/// CR 701.20a + CR 608.2c + CR 303.4f + CR 122.6: the paused-entry
/// composition — printed Wakanda Forever! cast, Pacifism Aura first keep,
/// answered CR 303.4f attachment choice, then the parked second keep raised
/// as a `DigChoice` through the public submit path. THE REGRESSION
/// ASSERTION is the second prompt: a parked-delivery drop of `second_keep`
/// (invisible to every prior test, which never pause with a keep pending)
/// surfaces here as a missing prompt.
///
/// CR 303.4a is the N/A contrast: this Aura is PUT onto the battlefield, not
/// cast, so no spell-target choice exists — only the entering-Aura host
/// choice (CR 303.4f, a choice, not a target per CR 115.1).
#[test]
fn wakanda_forever_paused_aura_keep_preserves_second_keep_and_counter() {
    let PausedAuraSetup {
        mut runner,
        aura,
        creatures,
        sorcery,
        sentinel,
        host_a,
        host_b,
    } = setup_paused_aura_keep();
    let _ = host_b;

    // Stage 3: the parked second keep is raised as a Hand `DigChoice` over
    // the five-card remainder, stamped with the first keep (RR3).
    let remainder = match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            kept_destination,
            up_to,
            selectable_cards,
            prior_kept,
            ..
        } => {
            assert_eq!(*keep_count, 1);
            assert!(up_to, "the hand keep is optional");
            assert_eq!(
                *kept_destination,
                Some(Zone::Hand),
                "second keep routes to hand"
            );
            assert_eq!(cards.len(), 5, "the remainder is the five unkept cards");
            assert!(!cards.contains(&aura), "the first keep left the remainder");
            assert_eq!(
                *prior_kept,
                vec![aura],
                "the raised prompt carries the kept Aura stamp"
            );
            assert!(
                creatures.iter().all(|id| selectable_cards.contains(id)),
                "every remainder creature is selectable for the hand keep"
            );
            assert!(
                !selectable_cards.contains(&sorcery),
                "the sorcery fails the permanent filter on the second prompt"
            );
            cards.clone()
        }
        other => panic!("expected second DigChoice, got {other:?}"),
    };

    // Hostile: submitting the nonpermanent through the SECOND prompt is
    // rejected, and the rejection is atomic.
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![sorcery],
            })
            .is_err(),
        "a sorcery submit through the second prompt must be rejected"
    );
    match &runner.state().waiting_for {
        WaitingFor::DigChoice { cards, .. } => {
            assert_eq!(
                cards.len(),
                5,
                "the rejected submit leaves the second prompt unchanged"
            );
        }
        _other => panic!("expected the second DigChoice to survive rejection"),
    }

    let to_hand = creatures[0];
    runner
        .act(GameAction::SelectCards {
            cards: vec![to_hand],
        })
        .expect("keeping one of five must be accepted");
    runner.advance_until_stack_empty();

    // Final zones (CR 608.2c: instructions in written order — both keeps
    // settle, then the rest routes to the graveyard).
    let st = runner.state();
    assert_eq!(
        st.objects[&aura].zone,
        Zone::Battlefield,
        "the Aura keep is on the battlefield"
    );
    assert_eq!(
        st.objects[&aura].attached_to,
        Some(AttachTarget::Object(host_a)),
        "the Aura attached to the chosen host"
    );
    assert!(
        !st.objects[&aura].tapped,
        "CR 110.5b: the Aura enters untapped (no enter_tapped leakage)"
    );
    assert_eq!(
        st.objects[&to_hand].zone,
        Zone::Hand,
        "hand keep is in hand"
    );
    for id in remainder.iter().filter(|id| **id != to_hand) {
        assert_eq!(
            st.objects[id].zone,
            Zone::Graveyard,
            "every other revealed card is in the graveyard"
        );
    }
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
    assert!(
        matches!(st.waiting_for, WaitingFor::Priority { .. }),
        "the spell completes to Priority, got {:?}",
        st.waiting_for
    );

    // CR 122.6 + CR 614.1c: the indestructible counter survived the park
    // and grants the keyword through layers.
    let counters = counters_of(&runner, aura);
    assert_eq!(
        counters.get(&CounterType::Keyword(KeywordKind::Indestructible)),
        Some(&1),
        "one indestructible counter, got {counters:?}"
    );
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&aura].has_keyword(&Keyword::Indestructible),
        "the counter grants indestructible"
    );
}

/// CR 608.2d: the second "you may" is still OFFERED after a paused first
/// keep — the prompt must APPEAR independently of its answer — and declining
/// it mills the remainder.
#[test]
fn wakanda_forever_declining_second_keep_after_paused_first_keep_mills_remainder() {
    let PausedAuraSetup {
        mut runner,
        aura,
        creatures: _creatures,
        sorcery,
        sentinel,
        host_a,
        host_b,
    } = setup_paused_aura_keep();
    let _ = (host_a, host_b);

    // The second prompt is raised even though the first keep paused: Hand,
    // up-to, five remainder cards.
    let remainder = match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            kept_destination,
            up_to,
            ..
        } => {
            assert_eq!(*keep_count, 1);
            assert!(up_to, "the hand keep is optional");
            assert_eq!(
                *kept_destination,
                Some(Zone::Hand),
                "second keep routes to hand"
            );
            assert_eq!(cards.len(), 5, "the remainder is the five unkept cards");
            assert!(
                cards.contains(&sorcery),
                "the sorcery stays in the remainder pile"
            );
            cards.clone()
        }
        other => panic!("expected second DigChoice, got {other:?}"),
    };

    // CR 608.2d: decline the optional second keep — the empty submit is
    // accepted on the post-pause prompt.
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining the second keep must be accepted");
    runner.advance_until_stack_empty();

    // All five remainder cards (including the sorcery) mill; nothing strands.
    for id in &remainder {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Graveyard,
            "a declined second keep mills the whole remainder"
        );
    }
    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Battlefield,
        "the Aura keep is on the battlefield"
    );
    let counters = counters_of(&runner, aura);
    assert_eq!(
        counters.get(&CounterType::Keyword(KeywordKind::Indestructible)),
        Some(&1),
        "one indestructible counter, got {counters:?}"
    );
    assert_eq!(
        runner.state().objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the spell completes to Priority, got {:?}",
        runner.state().waiting_for
    );
}
