//! Space Beleren P1: sector foundation + keyword (U1-storage/wipe + U2).
//!
//! CR 702.158a-e + CR 704.5u: `Sector` designations exist with the correct
//! lifecycle (zone-exit/entry clear, copy non-inheritance, control-change
//! keep, wipe when no live sculptor) and the sculptor line parses to
//! `Keyword::SpaceSculptor`. Loyalty lines stay honest-`Unimplemented` (no
//! parser change in this phase).
//!
//! Oracle text (verbatim, MTGJSON 5.3.0+20261124):
//! - Space Beleren: "Space sculptor (Space Beleren divides the battlefield into alpha, beta, and gamma sectors. If a creature isn't assigned to a sector, its controller assigns it to one. Opponents assign first.)\n[+1]: Creatures in each sector can be blocked this turn only by creatures in the same sector.\n[\u{2212}1]: Put a +1/+1 counter on each creature in the sector of your choice.\n[\u{2212}5]: Destroy all creatures in the sector of your choice."
//! - Clone: "You may have this creature enter as a copy of any creature on the battlefield."
//!
//! Sectors are set directly in these tests: the CR 704.5u assignment prompt
//! (one player at a time deciding for all of their unassigned creatures)
//! lands in phase 2, as do all M1-M19 runtime rows.

use std::str::FromStr;

use engine::game::game_object::{GameObject, PhaseOutCause, PhaseStatus};
use engine::game::printed_cards::{install_copiable_values_as_base, intrinsic_copiable_values};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::{PendingTrigger, PendingTriggerContext};
use engine::game::zones::{create_object, move_to_zone};
use engine::types::ability::{Effect, KeywordAction, ResolvedAbility};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastingVariant, CombatDamageSubStep, DeferredTriggerQueue, StackEntry, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::sector::Sector;
use engine::types::zones::Zone;

const CLONE_ORACLE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";

// Space Beleren's printed sculptor line (verbatim, MTGJSON 5.3.0+20261124;
// MTGJSON `keywords` is null for Space Beleren, so the Oracle line is the
// sole recovery surface for the keyword).
const SPACE_BELEREN_SCULPTOR_LINE: &str = "Space sculptor (Space Beleren divides the battlefield into alpha, beta, and gamma sectors. If a creature isn't assigned to a sector, its controller assigns it to one. Opponents assign first.)";

// P1-T1: Sector round-trip.
#[test]
fn sector_round_trip() {
    for (text, expected) in [
        ("alpha", Sector::Alpha),
        ("Alpha", Sector::Alpha),
        ("ALPHA", Sector::Alpha),
        ("beta", Sector::Beta),
        ("Beta", Sector::Beta),
        ("BETA", Sector::Beta),
        ("gamma", Sector::Gamma),
        ("Gamma", Sector::Gamma),
        ("GAMMA", Sector::Gamma),
    ] {
        assert_eq!(Sector::from_str(text), Ok(expected), "{text:?}");
    }
    assert_eq!(Sector::Alpha.to_string(), "Alpha");
    assert_eq!(Sector::Beta.to_string(), "Beta");
    assert_eq!(Sector::Gamma.to_string(), "Gamma");
    for sector in [Sector::Alpha, Sector::Beta, Sector::Gamma] {
        assert_eq!(Sector::from_str(&sector.to_string()), Ok(sector));
        let json = serde_json::to_value(sector).unwrap();
        assert_eq!(
            serde_json::from_value::<Sector>(json.clone()).unwrap(),
            sector,
            "{json}"
        );
    }
    for text in ["", "alph", "delta", "alpha beta"] {
        assert_eq!(Sector::from_str(text), Err(()), "{text:?}");
    }
    // Non-ASCII input is rejected, never panics.
    assert_eq!(Sector::from_str("αlpha"), Err(()));
}

// P1-T2: sculptor line parses to `Keyword::SpaceSculptor`.
#[test]
fn space_sculptor_keyword_parse() {
    for text in [
        "space sculptor",
        "Space sculptor",
        "Space Sculptor",
        "SPACESCuLPTOR",
    ] {
        assert_eq!(
            Keyword::from_str(text).unwrap(),
            Keyword::SpaceSculptor,
            "{text:?}"
        );
    }
    // Tagged card-data form round-trips through `keyword_from_tagged`.
    let tagged = serde_json::json!({"SpaceSculptor": null});
    assert_eq!(
        serde_json::from_value::<Keyword>(tagged).unwrap(),
        Keyword::SpaceSculptor
    );
    let json = serde_json::to_value(Keyword::SpaceSculptor).unwrap();
    assert_eq!(
        serde_json::from_value::<Keyword>(json.clone()).unwrap(),
        Keyword::SpaceSculptor,
        "{json}"
    );
    assert_eq!(Keyword::SpaceSculptor.to_string(), "Space Sculptor");
    assert_eq!(Keyword::SpaceSculptor.kind(), KeywordKind::SpaceSculptor);
    assert!(Keyword::SpaceSculptor.kind_identifies_ability());
    assert!(Keyword::SpaceSculptor.is_battlefield_display_relevant());
    // `has_keyword` answers by discriminant on a live object.
    let mut obj = GameObject::new(
        ObjectId(1),
        CardId(1),
        PlayerId(0),
        "Space Beleren".to_string(),
        Zone::Battlefield,
    );
    obj.keywords.push(Keyword::SpaceSculptor);
    assert!(obj.has_keyword(&Keyword::SpaceSculptor));
    assert!(!obj.has_keyword(&Keyword::Flying));
    // Control: an unrelated unit keyword still parses alongside.
    assert_eq!(Keyword::from_str("menace").unwrap(), Keyword::Menace);
    // Near-misses stay `Unknown`, never sculptor.
    for text in ["", "space sculptors", "space", "sculptor"] {
        assert!(
            matches!(Keyword::from_str(text).unwrap(), Keyword::Unknown(_)),
            "{text:?}"
        );
    }
}

// P1-T2 (production half): Space Beleren's printed sculptor reminder line,
// fed through the real Oracle pipeline with empty MTGJSON keyword names (the
// production input shape when MTGJSON `keywords` is null), must reach card
// data as `Keyword::SpaceSculptor` — not just `FromStr`.
#[test]
fn space_sculptor_reminder_line_reaches_card_data_through_oracle_pipeline() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let beleren = scenario
        .add_planeswalker_from_oracle(
            P0,
            "Space Beleren",
            "Beleren",
            4,
            SPACE_BELEREN_SCULPTOR_LINE,
        )
        .id();
    let runner = scenario.build();
    let obj = runner.state().objects.get(&beleren).unwrap();
    assert!(
        obj.keywords.contains(&Keyword::SpaceSculptor),
        "the printed sculptor line must reach card data as Keyword::SpaceSculptor, got {:?}",
        obj.keywords
    );
    assert!(
        obj.has_keyword(&Keyword::SpaceSculptor),
        "the sculptor keyword must answer on the live object"
    );
    // Honesty pin: the line must not smuggle an Unknown marker alongside.
    assert!(
        !obj.keywords
            .iter()
            .any(|k| matches!(k, Keyword::Unknown(_))),
        "no Unknown residue: {:?}",
        obj.keywords
    );
}

// P1-T3: battlefield exit clears the designation (entry is pinned in-crate:
// no public flow can put a designation on an object before its entry reset
// runs). Control-change keep is covered by the S1-5 write-site audit; the
// M4 runtime pin lands in phase 2 with the prompt.
#[test]
fn sector_battlefield_exit_clears_designation() {
    let mut obj = GameObject::new(
        ObjectId(1),
        CardId(1),
        PlayerId(0),
        "Sectored".to_string(),
        Zone::Battlefield,
    );
    // Fresh objects carry no designation.
    assert!(obj.sector.is_none());
    obj.sector = Some(Sector::Alpha);
    obj.monstrous = true;
    obj.harnessed = true;

    obj.reset_for_battlefield_exit();

    assert!(
        obj.sector.is_none(),
        "battlefield exit must clear the sector designation (CR 400.7)"
    );
    // Lockstep pins: the pre-existing exit-clear neighbors clear in the same
    // call, so the new clear cannot drift out of the reset.
    assert!(!obj.monstrous, "monstrous exit-clear pin (CR 701.37b)");
    assert!(!obj.harnessed, "harnessed exit-clear pin (CR 701.64b)");
    // Idempotence: a second exit clear changes nothing.
    obj.reset_for_battlefield_exit();
    assert!(obj.sector.is_none());
}

// P1-T4 (struct half): a copy acquires copiable values only (CR 707.2 +
// CR 702.158b); the designation is not among them.
#[test]
fn sector_is_not_copied_by_copiable_values_install() {
    let mut original = GameObject::new(
        ObjectId(1),
        CardId(1),
        PlayerId(0),
        "Sectoid".to_string(),
        Zone::Battlefield,
    );
    original.base_name = "Sectoid".to_string();
    original.base_keywords = vec![Keyword::Flying];
    original.sector = Some(Sector::Gamma);

    let values = intrinsic_copiable_values(&original);
    let mut fresh = GameObject::new(
        ObjectId(2),
        CardId(2),
        PlayerId(0),
        "Fresh".to_string(),
        Zone::Battlefield,
    );
    install_copiable_values_as_base(&mut fresh, &values);

    assert!(
        fresh.sector.is_none(),
        "installing copiable values must not transfer the designation"
    );
    // Sibling pins proving the install itself ran.
    assert_eq!(fresh.name, "Sectoid");
    assert!(fresh.has_keyword(&Keyword::Flying));
    // Guard: the original keeps its designation.
    assert_eq!(original.sector, Some(Sector::Gamma));
}

fn pool_mana(color: ManaType) -> ManaUnit {
    ManaUnit::new(color, ObjectId(0), false, vec![])
}

// P1-T4 (production half): Clone enters as a copy of a sectored creature and
// gets its own (empty) assignment; the original keeps its sector because a
// sculptor permanent is live.
#[test]
fn clone_entering_as_copy_of_sectored_creature_gets_no_designation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let clone = scenario
        .add_spell_to_hand_from_oracle(P0, "Clone", false, CLONE_ORACLE)
        .as_creature()
        .with_subtypes(vec!["Shapeshifter"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            pool_mana(ManaType::Colorless),
            pool_mana(ManaType::Colorless),
            pool_mana(ManaType::Colorless),
            pool_mana(ManaType::Blue),
        ],
    );
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&victim).unwrap().sector = Some(Sector::Alpha);
    // P2's live assignment prompt would otherwise park on the unassigned
    // sculptor before Clone resolves; the sculptor's own sector is setup
    // noise for this copy-non-inheritance pin.
    runner
        .state_mut()
        .objects
        .get_mut(&sculptor)
        .unwrap()
        .sector = Some(Sector::Alpha);

    let card_id = runner.state().objects[&clone].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: clone,
            card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("casting Clone must succeed");
    runner.advance_until_stack_empty();
    let WaitingFor::ReplacementChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "Clone entry must pause for the copy replacement, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accepting the copy replacement must succeed");
    let mut saw_copy_target = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accepting the copy must succeed");
            }
            WaitingFor::CopyTargetChoice {
                player,
                valid_targets,
                ..
            } => {
                assert_eq!(player, P0);
                assert!(
                    valid_targets.contains(&victim),
                    "the copy choice must offer the sectored creature, got {valid_targets:?}"
                );
                saw_copy_target = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(engine::types::ability::TargetRef::Object(victim)),
                    })
                    .expect("copying the sectored creature must succeed");
                break;
            }
            _ => panic!(
                "unexpected prompt while Clone enters: {}",
                runner.waiting_for_kind()
            ),
        }
    }
    assert!(saw_copy_target, "Clone must prompt for its copy target");
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(state.objects[&clone].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&clone].name, "Grizzly Bears",
        "reach-guard: Clone entered copying the sectored creature"
    );
    assert!(
        state.objects[&clone].sector.is_none(),
        "a creature entering as a copy gets its own assignment (CR 702.158b)"
    );
    assert_eq!(
        state.objects[&victim].sector,
        Some(Sector::Alpha),
        "the original keeps its sector while a sculptor is live"
    );
    assert_eq!(
        state.objects[&sculptor].zone,
        Zone::Battlefield,
        "guard: the sculptor permanent is still live"
    );
}

/// P1-T5 fixture: a live sculptor permanent plus a sectored creature and a
/// sectored noncreature land.
fn wipe_fixture() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let land = scenario.add_basic_land(P0, engine::types::mana::ManaColor::Green);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&victim).unwrap().sector = Some(Sector::Alpha);
    runner.state_mut().objects.get_mut(&land).unwrap().sector = Some(Sector::Beta);
    (runner, sculptor, victim, land)
}

// P1-T5: with no live sculptor, the SBA pass wipes every designation,
// creatures and noncreatures alike.
#[test]
fn sector_wipe_clears_all_battlefield_permanents_when_no_sculptor_live() {
    let (mut runner, sculptor, victim, land) = wipe_fixture();
    // Guards: every designation present before the sculptor leaves (asserted
    // before the move in case the zone pipeline itself sweeps SBAs).
    assert_eq!(runner.state().objects[&victim].sector, Some(Sector::Alpha));
    assert_eq!(runner.state().objects[&land].sector, Some(Sector::Beta));
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), sculptor, Zone::Graveyard, &mut events);
    assert_eq!(
        runner.state().objects[&sculptor].zone,
        Zone::Graveyard,
        "guard: the sculptor really left the battlefield"
    );

    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);

    let state = runner.state();
    assert!(
        state.objects[&victim].sector.is_none(),
        "the creature loses its designation with no live sculptor (CR 702.158b)"
    );
    assert!(
        state.objects[&land].sector.is_none(),
        "noncreatures lose their designations too: wipe scope is all permanents"
    );
}

// P1-T5: while a sculptor permanent is live, the pass keeps every designation.
#[test]
fn sector_wipe_keeps_all_designations_while_sculptor_live() {
    let (mut runner, _sculptor, victim, land) = wipe_fixture();
    let mut events = Vec::new();

    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);

    let state = runner.state();
    assert_eq!(state.objects[&victim].sector, Some(Sector::Alpha));
    assert_eq!(state.objects[&land].sector, Some(Sector::Beta));
}

// P1-T5 any-quantifier pin: two sculptors, remove one, everything is kept.
#[test]
fn sector_wipe_keeps_designations_while_any_sculptor_remains() {
    let (mut runner, sculptor_a, victim, land) = wipe_fixture();
    let sculptor_b = create_object(
        runner.state_mut(),
        CardId(9001),
        P0,
        "Space Beleren Again".to_string(),
        Zone::Battlefield,
    );
    runner
        .state_mut()
        .objects
        .get_mut(&sculptor_b)
        .unwrap()
        .keywords
        .push(Keyword::SpaceSculptor);
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), sculptor_a, Zone::Graveyard, &mut events);
    assert_eq!(
        runner.state().objects[&sculptor_a].zone,
        Zone::Graveyard,
        "guard: the first sculptor really left"
    );

    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);

    let state = runner.state();
    assert_eq!(
        state.objects[&victim].sector,
        Some(Sector::Alpha),
        "one remaining sculptor keeps every designation live"
    );
    assert_eq!(state.objects[&land].sector, Some(Sector::Beta));
}

// P1-T5: a phased-out sculptor permanent does not count as live (CR 702.26b),
// but phased-out permanents keep their own designations.
#[test]
fn sector_wipe_fires_when_only_sculptor_is_phased_out() {
    let (mut runner, sculptor, victim, _land) = wipe_fixture();
    {
        let obj = runner.state_mut().objects.get_mut(&sculptor).unwrap();
        obj.phase_status = PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly,
        };
        obj.sector = Some(Sector::Gamma);
    }

    let mut events = Vec::new();
    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);

    let state = runner.state();
    assert!(
        state.objects[&victim].sector.is_none(),
        "a phased-out sculptor is treated as though it does not exist (CR 702.26b)"
    );
    assert_eq!(
        state.objects[&sculptor].sector,
        Some(Sector::Gamma),
        "phased-out permanents keep their own designations (CR 702.26b)"
    );
}

// P1-T5: a pass with no designations anywhere is a silent no-op.
#[test]
fn sector_wipe_pass_without_designations_changes_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let mut events = Vec::new();

    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);

    assert!(runner.state().objects[&bear].sector.is_none());
}

/// P1-T6 fixture: a sectored creature on the battlefield plus a departed
/// sculptor source in the graveyard. Fresh per case; nothing on the
/// battlefield has sculptor, so only the case's own source can keep liveness.
fn liveness_fixture() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let sculptor = create_object(
        runner.state_mut(),
        CardId(9101),
        P0,
        "Space Beleren".to_string(),
        Zone::Graveyard,
    );
    runner
        .state_mut()
        .objects
        .get_mut(&sculptor)
        .unwrap()
        .keywords
        .push(Keyword::SpaceSculptor);
    runner.state_mut().objects.get_mut(&victim).unwrap().sector = Some(Sector::Alpha);
    (runner, victim, sculptor)
}

fn stack_entry(id: u64, source: ObjectId, kind: StackEntryKind) -> StackEntry {
    StackEntry {
        id: ObjectId(id),
        source_id: source,
        controller: P0,
        kind,
    }
}

fn sculptor_ability(source: ObjectId) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::unimplemented("loyalty", "this sculptor's own ability"),
        vec![],
        source,
        P0,
    )
}

fn run_pass_and_read_sector(runner: &mut GameRunner, victim: ObjectId) -> Option<Sector> {
    let mut events = Vec::new();
    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);
    runner.state().objects[&victim].sector
}

// P1-T6: an activated ability on the stack whose source has space sculptor
// keeps designations live (CR 113.7a; the -5 case: Beleren in the graveyard
// while its own ability resolves).
#[test]
fn sculptor_liveness_activated_ability_from_departed_source() {
    let (mut runner, victim, sculptor) = liveness_fixture();
    runner.state_mut().stack.push_back(stack_entry(
        9201,
        sculptor,
        StackEntryKind::ActivatedAbility {
            source_id: sculptor,
            ability: Box::new(sculptor_ability(sculptor)),
        },
    ));
    assert_eq!(
        run_pass_and_read_sector(&mut runner, victim),
        Some(Sector::Alpha)
    );
}

// P1-T6: same for a triggered ability.
#[test]
fn sculptor_liveness_triggered_ability_from_departed_source() {
    let (mut runner, victim, sculptor) = liveness_fixture();
    runner.state_mut().stack.push_back(stack_entry(
        9202,
        sculptor,
        StackEntryKind::TriggeredAbility {
            source_id: sculptor,
            ability: Box::new(sculptor_ability(sculptor)),
            condition: None,
            trigger_event: None,
            description: None,
            source_name: String::new(),
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        },
    ));
    assert_eq!(
        run_pass_and_read_sector(&mut runner, victim),
        Some(Sector::Alpha)
    );
}

// P1-T6: keyword-action sources read through their per-payload pins: Equip
// via `equipment`, Crew/Saddle/Station via `source`.
#[test]
fn sculptor_liveness_keyword_action_payload_pins() {
    for (tag, action) in [
        (
            "Equip",
            KeywordAction::Equip {
                equipment: ObjectIncarnationRef::of(ObjectId(0), 0),
                target_creature: ObjectIncarnationRef::of(ObjectId(0), 0),
            },
        ),
        (
            "Crew",
            KeywordAction::Crew {
                source: ObjectIncarnationRef::of(ObjectId(0), 0),
                paid_creature_ids: vec![],
            },
        ),
        (
            "Saddle",
            KeywordAction::Saddle {
                source: ObjectIncarnationRef::of(ObjectId(0), 0),
                paid_creature_ids: vec![],
            },
        ),
        (
            "Station",
            KeywordAction::Station {
                source: ObjectIncarnationRef::of(ObjectId(0), 0),
                paid_creature_id: ObjectId(0),
                snapshot_power: 2,
            },
        ),
    ] {
        let (mut runner, victim, sculptor) = liveness_fixture();
        // Bind the case's pin to the sculptor source (incarnation 0: fresh).
        let action = match action {
            KeywordAction::Equip {
                target_creature, ..
            } => KeywordAction::Equip {
                equipment: ObjectIncarnationRef::of(sculptor, 0),
                target_creature,
            },
            KeywordAction::Crew {
                paid_creature_ids, ..
            } => KeywordAction::Crew {
                source: ObjectIncarnationRef::of(sculptor, 0),
                paid_creature_ids,
            },
            KeywordAction::Saddle {
                paid_creature_ids, ..
            } => KeywordAction::Saddle {
                source: ObjectIncarnationRef::of(sculptor, 0),
                paid_creature_ids,
            },
            KeywordAction::Station {
                paid_creature_id,
                snapshot_power,
                ..
            } => KeywordAction::Station {
                source: ObjectIncarnationRef::of(sculptor, 0),
                paid_creature_id,
                snapshot_power,
            },
        };
        runner.state_mut().stack.push_back(stack_entry(
            9210,
            sculptor,
            StackEntryKind::KeywordAction { action },
        ));
        assert_eq!(
            run_pass_and_read_sector(&mut runner, victim),
            Some(Sector::Alpha),
            "{tag} from a sculptor source keeps designations live"
        );
    }
}

// P1-T6: a spell on the stack is not an ability (CR 112.1) — even one whose
// stack row names a sculptor card.
#[test]
fn sculptor_liveness_spell_from_sculptor_card_is_not_live() {
    let (mut runner, victim, sculptor) = liveness_fixture();
    runner.state_mut().stack.push_back(stack_entry(
        9221,
        sculptor,
        StackEntryKind::Spell {
            card_id: CardId(9101),
            ability: None,
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    ));
    assert_eq!(run_pass_and_read_sector(&mut runner, victim), None);
}

// P1-T6: combat damage on the stack is neither a spell nor an ability.
#[test]
fn sculptor_liveness_combat_damage_is_not_live() {
    let (mut runner, victim, sculptor) = liveness_fixture();
    runner.state_mut().stack.push_back(stack_entry(
        9222,
        sculptor,
        StackEntryKind::CombatDamage {
            sub_step: CombatDamageSubStep::Regular,
            assignments: vec![],
        },
    ));
    assert_eq!(run_pass_and_read_sector(&mut runner, victim), None);
}

// P1-T6: a deferred trigger whose source has sculptor keeps liveness; a
// deferred trigger from a plain source does not.
#[test]
fn sculptor_liveness_deferred_trigger_sources() {
    let (mut runner, victim, sculptor) = liveness_fixture();
    let ctx = PendingTriggerContext::single(PendingTrigger::ordinary(
        sculptor,
        P0,
        None,
        Box::new(sculptor_ability(sculptor)),
        0,
    ));
    runner.state_mut().deferred_triggers = DeferredTriggerQueue::from_contexts_for_tests(vec![ctx]);
    assert_eq!(
        run_pass_and_read_sector(&mut runner, victim),
        Some(Sector::Alpha)
    );

    let (mut runner, victim, _sculptor) = liveness_fixture();
    let plain = create_object(
        runner.state_mut(),
        CardId(9102),
        P0,
        "Plain".to_string(),
        Zone::Graveyard,
    );
    let ctx = PendingTriggerContext::single(PendingTrigger::ordinary(
        plain,
        P0,
        None,
        Box::new(sculptor_ability(plain)),
        0,
    ));
    runner.state_mut().deferred_triggers = DeferredTriggerQueue::from_contexts_for_tests(vec![ctx]);
    assert_eq!(run_pass_and_read_sector(&mut runner, victim), None);
}

// P1-T6: a purged source (object record gone, e.g. a token per CR 111.7)
// answers via last known information: sculptor LKI keeps liveness, plain
// LKI does not.
#[test]
fn sculptor_liveness_purged_source_answers_via_lki() {
    let (mut runner, victim, sculptor) = liveness_fixture();
    let snapshot = runner.state().objects[&sculptor].snapshot_public_characteristics();
    assert!(
        snapshot.keywords.contains(&Keyword::SpaceSculptor),
        "guard: the captured LKI really carries sculptor"
    );
    runner.state_mut().lki_cache.insert(sculptor, snapshot);
    runner.state_mut().objects.remove(&sculptor);
    runner.state_mut().stack.push_back(stack_entry(
        9231,
        sculptor,
        StackEntryKind::ActivatedAbility {
            source_id: sculptor,
            ability: Box::new(sculptor_ability(sculptor)),
        },
    ));
    assert_eq!(
        run_pass_and_read_sector(&mut runner, victim),
        Some(Sector::Alpha)
    );

    let (mut runner, victim, _sculptor) = liveness_fixture();
    let plain = create_object(
        runner.state_mut(),
        CardId(9103),
        P0,
        "Plain".to_string(),
        Zone::Graveyard,
    );
    let snapshot = runner.state().objects[&plain].snapshot_public_characteristics();
    runner.state_mut().lki_cache.insert(plain, snapshot);
    runner.state_mut().objects.remove(&plain);
    runner.state_mut().stack.push_back(stack_entry(
        9232,
        plain,
        StackEntryKind::ActivatedAbility {
            source_id: plain,
            ability: Box::new(sculptor_ability(plain)),
        },
    ));
    assert_eq!(run_pass_and_read_sector(&mut runner, victim), None);
}
