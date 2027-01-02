//! Integration tests for **Uldaros Theorix** (`FRA #159`) and its general card classes:
//! - Class A: Gendered cast-provenance intervening-if (`if you cast him/her`) — CR 603.4 + CR 601.2
//! - Class B: `TargetSelectionConstraint::DistinctCardTypes` (`of each card type`) — CR 115.1 + CR 205.2a + CR 300.1 + CR 308 + CR 601.2c + CR 608.2b/h
//! - Class C: `Effect::CastCopyOfCard` whole-set `TotalManaValue` constraint, permanent-spell copy → token, Aura copy announcement, and `{X}` → X=0 — CR 707.12 + CR 707.12a + CR 707.10f + CR 608.3c/f + CR 303.4a + CR 107.3b + CR 202.3e

use engine::ai_support::{candidate_actions, legal_actions};
use engine::game::engine::EngineError;
use engine::game::game_object::BackFaceData;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{apply_card_face_to_back_face, apply_card_face_to_object};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{ChooseFromZoneConstraint, Comparator, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card::{CardFace, LayoutKind};
use engine::types::card_type::{CardType, CoreType};
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, TargetSelectionConstraint, WaitingFor};
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::object_data::AttachTarget;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::{ObjectProvenanceEdit, ResolvedRulesCommand};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Verbatim printed Oracle text for Uldaros Theorix (`FRA #159`).
const ULDAROS_THEORIX: &str = "Flying\nWhen Uldaros Theorix enters, if you cast him, exile up to one target nonland card of each card type from your graveyard. Copy those cards. You may cast any number of spells with total mana value 6 or less from among the copies without paying their mana costs. (Permanent spells cast this way become tokens.)";

/// Verbatim printed Oracle texts for supporting cards.
const LLANOWAR_ELVES: &str = "{T}: Add {G}.";
const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const ELVISH_VISIONARY: &str = "When this creature enters, draw a card.";
const PACIFISM: &str = "Enchant creature\nEnchanted creature can't attack or block.";
const BLAZE: &str = "Blaze deals X damage to any target.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const TARFIRE: &str = "Tarfire deals 2 damage to any target.";
const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";
const DIVINATION: &str = "Draw two cards.";
const COUNTERSPELL: &str = "Counter target spell.";
const ORNITHOPTER: &str = "Flying";
const THRILL_OF_POSSIBILITY: &str =
    "As an additional cost to cast this spell, discard a card.\nDraw two cards.";
const HEDRON_ARCHIVE: &str = "{T}: Add {C}{C}.\n{2}, {T}, Sacrifice this artifact: Draw two cards.";
const WORN_POWERSTONE: &str = "This artifact enters tapped.\n{T}: Add {C}{C}.";
const FIRE: &str = "Fire deals 2 damage divided as you choose among one or two targets.";
const ICE: &str = "Tap target permanent.\nDraw a card.";
const ALIVE: &str = "Create a 3/3 green Centaur creature token.\nFuse (You may cast one or both halves of this card from your hand.)";
const WELL: &str = "You gain 2 life for each creature you control.\nFuse (You may cast one or both halves of this card from your hand.)";
const WILD_GROWTH: &str =
    "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.";
const SOL_RING: &str = "{T}: Add {C}{C}.";
const CLING_TO_DUST: &str = "Exile target card from a graveyard. If it was a creature card, you gain 3 life. Otherwise, you draw a card.\nEscape—{3}{B}, Exile five other cards from your graveyard. (You may cast this card from your graveyard for its escape cost.)";
const ZOMBIFY: &str = "Return target creature card from your graveyard to the battlefield.";
const AETHERSNATCH: &str = "Gain control of target spell. You may choose new targets for it. (If that spell becomes a permanent, it enters under your control.)";

fn build_split_face(
    name: &str,
    core_type: CoreType,
    mana_cost: ManaCost,
    oracle_text: &str,
) -> CardFace {
    let type_name = match core_type {
        CoreType::Instant => "Instant",
        CoreType::Sorcery => "Sorcery",
        other => panic!("unexpected split face core type: {other:?}"),
    };
    let parsed = parse_oracle_text(oracle_text, name, &[], &[type_name.to_string()], &[]);
    CardFace {
        name: name.to_string(),
        mana_cost,
        card_type: CardType {
            core_types: vec![core_type],
            ..Default::default()
        },
        oracle_text: Some(oracle_text.to_string()),
        keywords: parsed.extracted_keywords,
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        additional_cost: parsed.additional_cost,
        ..Default::default()
    }
}

fn attach_split_card(
    runner: &mut GameRunner,
    id: ObjectId,
    front: &CardFace,
    back: &CardFace,
    _fuse: bool,
) {
    let obj = runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("split card exists");
    apply_card_face_to_object(obj, front);
    let mut back_data = BackFaceData::default();
    apply_card_face_to_back_face(&mut back_data, back);
    back_data.layout_kind = Some(LayoutKind::Split);
    obj.back_face = Some(back_data);
}

fn uldaros_mana_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![
            ManaCostShard::Blue,
            ManaCostShard::Black,
            ManaCostShard::Black,
        ],
        generic: 3,
    }
}

fn uldaros_mana_pool() -> Vec<ManaUnit> {
    vec![
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
    ]
}

fn add_uldaros_to_hand(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
    sc.add_creature_to_hand(player, "Uldaros Theorix", 5, 5)
        .as_legendary()
        .with_subtypes(vec!["Elder", "Sphinx"])
        .with_mana_cost(uldaros_mana_cost())
        .from_oracle_text_with_keywords(&["Flying"], ULDAROS_THEORIX)
        .id()
}

fn cast_from_hand(runner: &mut GameRunner, object_id: ObjectId) {
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast spell from hand");
}

/// Pass priority until the engine either reaches a non-priority prompt or the
/// stack is empty and we're back at Priority.
fn advance_to_prompt_or_empty_stack(runner: &mut GameRunner) {
    for _ in 0..80 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve stack");
            }
            _ => return,
        }
    }
    panic!(
        "did not reach prompt or empty stack; waiting_for={:?}, stack_len={}",
        runner.state().waiting_for,
        runner.state().stack.len()
    );
}

// ---------------------------------------------------------------------------
// Row 1: Gendered intervening-if "if you cast him" (CR 603.4 + CR 601.2)
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_trigger_fires_only_when_cast() {
    // (a) Positive reach-guard: casting Uldaros Theorix from hand fires the ETB
    // trigger and unconditionally enters `WaitingFor::TriggerTargetSelection`.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let bear = sc
            .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            })
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);

        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                player,
                selection,
                target_constraints,
                ..
            } => {
                assert_eq!(*player, P0);
                assert!(selection
                    .current_legal_targets
                    .contains(&TargetRef::Object(bear)));
                assert!(target_constraints
                    .iter()
                    .any(|c| matches!(c, TargetSelectionConstraint::DistinctCardTypes { .. })));
            }
            other => {
                panic!("casting Uldaros Theorix must open TriggerTargetSelection, got {other:?}")
            }
        }
    }

    // (b) Negative: returning Uldaros Theorix from graveyard via Zombify (put
    // onto battlefield without casting) must NOT fire the ETB trigger.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ],
        );
        let uldaros = sc
            .add_creature_to_graveyard(P0, "Uldaros Theorix", 5, 5)
            .as_legendary()
            .with_subtypes(vec!["Elder", "Sphinx"])
            .with_mana_cost(uldaros_mana_cost())
            .from_oracle_text_with_keywords(&["Flying"], ULDAROS_THEORIX)
            .id();
        let bear = sc.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2).id();
        let zombify = sc
            .add_spell_to_hand_from_oracle(P0, "Zombify", false, ZOMBIFY)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 3,
            })
            .id();
        let mut runner = sc.build();

        let zombify_card = runner.state().objects[&zombify].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: zombify,
                card_id: zombify_card,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast Zombify targeting Uldaros Theorix");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "casting Zombify must open TargetSelection, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(uldaros)),
            })
            .expect("select Uldaros Theorix as Zombify target");
        advance_to_prompt_or_empty_stack(&mut runner);

        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "reanimated Uldaros Theorix must NOT trigger; got {:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&uldaros].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&bear].zone,
            Zone::Graveyard,
            "graveyard card must stay untouched when intervening-if fails"
        );
    }
}

/// CR 109.5 + CR 603.4 + CR 601.2: Active-voice "if you cast him" scopes the
/// caster to the trigger's controller ("you"). When P0 casts Uldaros Theorix
/// and P1 steals it on the stack with Aethersnatch, Uldaros enters under P1's
/// control, so P1 did not cast it and the ETB trigger must NOT fire.
/// Paired positive reach-guard: `uldaros_theorix_trigger_fires_only_when_cast`
/// (part a) confirms normal P0 cast opens `TriggerTargetSelection` for P0.
#[test]
fn uldaros_theorix_stolen_by_aethersnatch_does_not_trigger() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    sc.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let snatch = sc
        .add_spell_to_hand_from_oracle(P1, "Aethersnatch", true, AETHERSNATCH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 4,
        })
        .id();
    let p0_bear = sc
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let p1_bear = sc
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mut runner = sc.build();

    // P0 casts Uldaros Theorix and passes priority so P1 can respond.
    cast_from_hand(&mut runner, uldaros);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "expected P1 priority window to respond with Aethersnatch, got {:?}",
        runner.state().waiting_for
    );

    // P1 casts Aethersnatch targeting Uldaros Theorix, resolves it, and
    // declines choosing new targets (creature spell has no targets).
    runner.cast(snatch).target_object(uldaros).commit();
    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, .. }
        ),
        "Aethersnatch must offer optional new-targets choice to P1, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P1 declines choosing new targets");

    // Reach-guard: Aethersnatch resolved and transferred Uldaros on the stack to P1.
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(
        runner.state().objects[&uldaros].controller,
        P1,
        "reach-guard: Aethersnatch must transfer control of Uldaros Theorix spell to P1"
    );

    // Resolve Uldaros Theorix; it enters under P1's control and must NOT trigger.
    advance_to_prompt_or_empty_stack(&mut runner);
    assert_eq!(runner.state().objects[&uldaros].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&uldaros].controller, P1);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "stolen Uldaros Theorix must NOT open TriggerTargetSelection, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&p1_bear].zone,
        Zone::Graveyard,
        "P1's graveyard card must remain untouched"
    );
    assert_eq!(
        runner.state().objects[&p0_bear].zone,
        Zone::Graveyard,
        "P0's graveyard card must remain untouched"
    );
}

// ---------------------------------------------------------------------------
// Row 2: Land exclusion, 0-target legality, and empty-graveyard resolution
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_excludes_lands_and_allows_zero_targets() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let forest = sc.add_land_to_graveyard(P0, "Forest").id();
    let bear = sc
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mut runner = sc.build();

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);

    let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!(
            "expected TriggerTargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        selection
            .current_legal_targets
            .contains(&TargetRef::Object(bear)),
        "reach-guard: nonland creature must be legal"
    );
    assert!(
        !selection
            .current_legal_targets
            .contains(&TargetRef::Object(forest)),
        "Forest (Land) must be excluded by nonland filter"
    );

    // CR 115.6: choosing 0 targets ("up to one") is legal and resolves cleanly.
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("0 targets must be legal");
    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);

    // Empty graveyard control: trigger resolves cleanly with 0 targets and no stuck prompt.
    let mut empty_sc = GameScenario::new();
    empty_sc.at_phase(Phase::PreCombatMain);
    empty_sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros2 = add_uldaros_to_hand(&mut empty_sc, P0);
    let mut empty_runner = empty_sc.build();
    cast_from_hand(&mut empty_runner, uldaros2);
    advance_to_prompt_or_empty_stack(&mut empty_runner);
    assert!(empty_runner.state().stack.is_empty());
    assert!(matches!(
        empty_runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

// ---------------------------------------------------------------------------
// Row 3: Multi-type bipartite matching & prefix pruning (CR 205.2a + CR 601.2c)
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_bipartite_multi_type_targeting_and_pruning() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let bear = sc
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let elf = sc
        .add_creature_to_graveyard(P0, "Llanowar Elves", 1, 1)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id();
    let simulacrum = sc
        .add_creature_to_graveyard(P0, "Solemn Simulacrum", 2, 2)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 4,
        })
        .id();
    let sol_ring = sc
        .add_artifact_to_graveyard(P0, "Sol Ring")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 1,
        })
        .from_oracle_text(SOL_RING)
        .id();
    let mut runner = sc.build();

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);

    // Slot 0: pick Grizzly Bears (Creature).
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("pick Grizzly Bears");

    // Slot 1: Solemn Simulacrum (Artifact Creature) and Sol Ring (Artifact)
    // MUST be legal, while mono-Creature Llanowar Elves MUST be pruned.
    let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!(
            "expected TriggerTargetSelection for slot 1, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(simulacrum)));
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(sol_ring)));
    assert!(!selection
        .current_legal_targets
        .contains(&TargetRef::Object(elf)));
    assert!(
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(elf)),
            })
            .is_err(),
        "second mono-Creature must be rejected by DistinctCardTypes"
    );

    // Pick Solemn Simulacrum on slot 1 (occupies Artifact alongside Bear's Creature).
    // Sol Ring cannot fit into {Artifact, Creature} alongside Bear + Simulacrum,
    // so slot 2 has no legal targets left and targeting completes automatically.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(simulacrum)),
        })
        .expect("pick Solemn Simulacrum");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "3rd card cannot fit 2 saturated card types, so targeting must finish; got {:?}",
        runner.state().waiting_for
    );
    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { .. }
    ));
    assert_eq!(runner.state().objects[&bear].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&simulacrum].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&sol_ring].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&elf].zone, Zone::Graveyard);
}

// ---------------------------------------------------------------------------
// Row 4: Kindred counts as a distinct card type (CR 205.2a + CR 308)
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_kindred_instant_and_instant_both_targetable() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let bolt = sc
        .add_spell_to_graveyard(P0, "Lightning Bolt", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .from_oracle_text(LIGHTNING_BOLT)
        .id();
    let tarfire = sc
        .add_spell_to_graveyard(P0, "Tarfire", true)
        .with_subtypes(vec!["Goblin"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .from_oracle_text(TARFIRE)
        .id();
    let opt_card = sc
        .add_spell_to_graveyard(P0, "Opt", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .from_oracle_text(OPT)
        .id();
    let mut runner = sc.build();
    {
        let obj = runner.state_mut().objects.get_mut(&tarfire).unwrap();
        obj.card_types.core_types = vec![CoreType::Kindred, CoreType::Instant];
        obj.base_card_types.core_types = vec![CoreType::Kindred, CoreType::Instant];
    }

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);

    // Pick Lightning Bolt (Instant).
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bolt)),
        })
        .expect("pick Lightning Bolt");

    // Slot 1: Tarfire (Kindred Instant) IS legal; mono-Instant Opt is pruned.
    let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!("expected TriggerTargetSelection for slot 1");
    };
    assert!(
        selection
            .current_legal_targets
            .contains(&TargetRef::Object(tarfire)),
        "Tarfire (Kindred Instant) must be legal alongside Lightning Bolt (Instant)"
    );
    assert!(
        !selection
            .current_legal_targets
            .contains(&TargetRef::Object(opt_card)),
        "second mono-Instant Opt must be pruned"
    );

    // Pick Tarfire -> Instant + Kindred saturated, Opt cannot be picked, targeting finishes.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(tarfire)),
        })
        .expect("pick Tarfire");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    advance_to_prompt_or_empty_stack(&mut runner);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&tarfire].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&opt_card].zone, Zone::Graveyard);
}

// ---------------------------------------------------------------------------
// Row 5: CR 608.2b / CR 608.2h partial graveyard departure & all-depart fizzle
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_partial_graveyard_departure_still_exiles_surviving_target() {
    // Part A: Target Bear + Sol Ring; in response, Cling to Dust exiles Bear.
    // Uldaros's trigger must still exile Sol Ring and offer its copy.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])],
        );
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let bear = sc
            .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            })
            .id();
        let sol_ring = sc
            .add_artifact_to_graveyard(P0, "Sol Ring")
            .with_mana_cost(ManaCost::Cost {
                shards: vec![],
                generic: 1,
            })
            .from_oracle_text(SOL_RING)
            .id();
        let cling = sc
            .add_spell_to_hand_from_oracle(P1, "Cling to Dust", true, CLING_TO_DUST)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 0,
            })
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear)),
            })
            .expect("target Grizzly Bears");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(sol_ring)),
            })
            .expect("target Sol Ring");

        // P0 passes priority; P1 casts Cling to Dust targeting Grizzly Bears in P0's graveyard.
        runner.act(GameAction::PassPriority).expect("P0 passes");
        let cling_card = runner.state().objects[&cling].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: cling,
                card_id: cling_card,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("P1 casts Cling to Dust on Bear");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "casting Cling to Dust must open TargetSelection, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear)),
            })
            .expect("P1 targets Grizzly Bears with Cling to Dust");

        // Resolve Cling to Dust and then Uldaros's ETB trigger.
        advance_to_prompt_or_empty_stack(&mut runner);

        assert_eq!(runner.state().objects[&bear].zone, Zone::Exile);
        assert_eq!(
            runner.state().objects[&sol_ring].zone,
            Zone::Exile,
            "surviving target Sol Ring must still be exiled under CR 608.2b"
        );
        match &runner.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(
                    cards,
                    &vec![sol_ring],
                    "only the surviving card exiled by Uldaros is offered to cast"
                );
            }
            other => panic!("expected ChooseFromZoneChoice for surviving Sol Ring, got {other:?}"),
        }
    }

    // Part B: All targeted cards leave graveyard before resolution -> trigger fizzles (CR 608.2b).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])],
        );
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let bear = sc
            .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            })
            .id();
        let cling = sc
            .add_spell_to_hand_from_oracle(P1, "Cling to Dust", true, CLING_TO_DUST)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 0,
            })
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear)),
            })
            .expect("target Grizzly Bears");
        runner.act(GameAction::PassPriority).expect("P0 passes");
        let cling_card = runner.state().objects[&cling].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: cling,
                card_id: cling_card,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("P1 exiles sole target");
        // With only `bear` in all graveyards, Cling to Dust auto-selects the
        // sole legal target and goes straight onto the stack above Uldaros's trigger.
        assert_eq!(
            runner.state().stack.len(),
            2,
            "Cling to Dust must be on the stack above Uldaros's trigger"
        );
        advance_to_prompt_or_empty_stack(&mut runner);

        assert_eq!(
            runner.state().objects[&bear].zone,
            Zone::Exile,
            "Cling to Dust must have exiled Grizzly Bears"
        );
        assert!(runner.state().stack.is_empty());
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "all targets departed -> trigger must fizzle without opening ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    }
}

// ---------------------------------------------------------------------------
// Row 6: Whole-set TotalManaValue <= 6 budget, originals remain exiled,
// empty decline, and multi-authority tracked-set isolation
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_total_mv_budget_enforced_and_originals_remain_exiled() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    // 4 distinct card types: Artifact (MV 4), Creature (MV 2), Sorcery (MV 3), Instant (MV 1).
    let mv4_artifact = sc
        .add_artifact_to_graveyard(P0, "Hedron Archive")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 4,
        })
        .id();
    let mv2_creature = sc
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mv3_sorcery = sc
        .add_spell_to_graveyard(P0, "Divination", false)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .from_oracle_text(DIVINATION)
        .id();
    let mv1_instant = sc
        .add_spell_to_graveyard(P0, "Opt", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .from_oracle_text(OPT)
        .id();
    // Seed library so Divination / Opt draw cleanly.
    sc.with_library_top(P0, &["Island", "Swamp", "Forest", "Mountain"]);
    // Multi-authority fixture: seed an unrelated exiled card & tracked set
    // prior to Uldaros resolving; it must NOT leak into Uldaros's choice.
    let unrelated = sc
        .add_spell_to_exile(P0, "Opt", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .from_oracle_text(OPT)
        .id();
    let mut runner = sc.build();
    runner
        .state_mut()
        .tracked_object_sets
        .insert(TrackedSetId(99), vec![unrelated]);

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);
    for card in [mv4_artifact, mv2_creature, mv3_sorcery, mv1_instant] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(card)),
            })
            .expect("target distinct card type");
    }
    advance_to_prompt_or_empty_stack(&mut runner);

    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            cards,
            up_to,
            constraint,
            ..
        } => {
            assert!(*up_to);
            assert_eq!(
                *constraint,
                Some(ChooseFromZoneConstraint::TotalManaValue {
                    comparator: Comparator::LE,
                    value: 6,
                })
            );
            assert_eq!(cards.len(), 4);
            assert!(
                !cards.contains(&unrelated),
                "unrelated prior tracked set must not leak into Uldaros's choice"
            );
        }
        other => panic!("expected ChooseFromZoneChoice with MV<=6, got {other:?}"),
    }

    // (a) Over-budget pick: MV 4 + MV 3 = 7 > 6 must be rejected.
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![mv4_artifact, mv3_sorcery],
            })
            .is_err(),
        "total MV 7 must be rejected"
    );

    // (b) Exact-budget pick: MV 4 + MV 2 = 6 <= 6 succeeds, casts copies from Exile,
    // resolves them as token permanents, and keeps all original cards in Exile.
    runner
        .act(GameAction::SelectCards {
            cards: vec![mv4_artifact, mv2_creature],
        })
        .expect("total MV 6 must be accepted");

    assert_eq!(runner.state().stack.len(), 2, "both copies pushed to stack");
    for entry in &runner.state().stack {
        let obj = &runner.state().objects[&entry.id];
        assert!(obj.is_copy);
        assert_eq!(obj.cast_from_zone, Some(Zone::Exile));
    }

    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    // Originals remain in Exile (CR 707.12).
    for orig in [mv4_artifact, mv2_creature, mv3_sorcery, mv1_instant] {
        assert_eq!(runner.state().objects[&orig].zone, Zone::Exile);
    }

    // (c) Decline case: submitting empty vec![] resolves cleanly with originals in Exile.
    let mut decline_sc = GameScenario::new();
    decline_sc.at_phase(Phase::PreCombatMain);
    decline_sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros2 = add_uldaros_to_hand(&mut decline_sc, P0);
    let bear2 = decline_sc
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mut decline_runner = decline_sc.build();
    cast_from_hand(&mut decline_runner, uldaros2);
    advance_to_prompt_or_empty_stack(&mut decline_runner);
    decline_runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear2)),
        })
        .expect("target bear2");
    advance_to_prompt_or_empty_stack(&mut decline_runner);
    assert!(matches!(
        decline_runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { .. }
    ));
    decline_runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining all copies must succeed");
    assert!(decline_runner.state().stack.is_empty());
    assert!(matches!(
        decline_runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(decline_runner.state().objects[&bear2].zone, Zone::Exile);
}

/// CR 707.12 + CR 719.3a: a copy of a prototype card may be cast prototyped, and
/// the total counts that form. Combat Thresher and Phyrexian Fleshgorger ({7}
/// each, prototype {2}{W} 1/1 and {1}{B}{B} 3/3) fit the total of 6 together,
/// but not with a third spell of mana value 1. The exiled cards keep their
/// printed characteristics (CR 719.4).
#[test]
fn uldaros_theorix_casts_copies_of_prototype_cards_as_prototyped_spells() {
    let db = shared_card_db().expect("the integration card fixture is present");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    // Combat Thresher draws a card as it enters.
    sc.with_library_top(P0, &["Island", "Swamp", "Forest", "Mountain"]);
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let [thresher, fleshgorger, opt] = ["Combat Thresher", "Phyrexian Fleshgorger", "Opt"]
        .map(|name| sc.add_real_card(P0, name, Zone::Graveyard, db));
    let mut runner = sc.build();

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);
    for card in [thresher, fleshgorger, opt] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(card)),
            })
            .expect("target distinct card type");
    }
    advance_to_prompt_or_empty_stack(&mut runner);
    let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 3, "each copy fits the total alone");

    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![thresher, fleshgorger, opt],
            })
            .is_err(),
        "the smallest total of the three is 3 + 3 + 1 = 7"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![thresher, fleshgorger],
        })
        .expect("3 + 3 fits the total of 6");
    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        runner.state().waiting_for
    );

    for (card, name, size, color) in [
        (thresher, "Combat Thresher", (1, 1), ManaColor::White),
        (
            fleshgorger,
            "Phyrexian Fleshgorger",
            (3, 3),
            ManaColor::Black,
        ),
    ] {
        let tokens: Vec<_> = runner
            .state()
            .battlefield
            .iter()
            .map(|id| &runner.state().objects[id])
            .filter(|object| object.name == name)
            .collect();
        let [token] = tokens[..] else {
            panic!("one {name} expected, got {}", tokens.len());
        };
        assert!(token.is_token, "{name}");
        assert!(token.prototype_form.is_some(), "{name}");
        assert_eq!(
            (
                token.power(Reader::Outside),
                token.toughness(Reader::Outside)
            ),
            (Some(size.0), Some(size.1)),
            "{name}"
        );
        assert_eq!(token.color, [color], "{name}");
        assert_eq!(token.effective_mana_value(), 3, "{name}");

        let printed = &runner.state().objects[&card];
        assert_eq!(printed.zone, Zone::Exile, "{name}");
        assert!(printed.prototype_form.is_none(), "{name}");
        assert!(printed.color.is_empty(), "{name}");
        assert_eq!(printed.effective_mana_value(), 7, "{name}");
    }
}

// ---------------------------------------------------------------------------
// Row 7: Permanent spell copies become tokens & do NOT run activated abilities
// ---------------------------------------------------------------------------

#[test]
fn cast_copy_of_permanent_with_activated_and_etb_abilities_becomes_token() {
    // Part A: Llanowar Elves copy enters as token without adding {G};
    // non-copy control enters with is_token == false.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        let mut pool = uldaros_mana_pool();
        pool.push(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));
        sc.with_mana_pool(P0, pool);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let gy_elves = sc
            .add_creature_to_graveyard(P0, "Llanowar Elves", 1, 1)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            })
            .from_oracle_text(LLANOWAR_ELVES)
            .id();
        let hand_elves = sc
            .add_creature_to_hand_from_oracle(P0, "Llanowar Elves", 1, 1, LLANOWAR_ELVES)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            })
            .id();
        let mut runner = sc.build();

        // Cast non-copy control from hand first (spends {G}).
        cast_from_hand(&mut runner, hand_elves);
        advance_to_prompt_or_empty_stack(&mut runner);
        assert_eq!(runner.state().objects[&hand_elves].zone, Zone::Battlefield);
        assert!(
            !runner.state().objects[&hand_elves].is_token,
            "non-copy Llanowar Elves must enter as a nontoken permanent"
        );

        // Now cast Uldaros Theorix, exile & cast copy of Llanowar Elves.
        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(gy_elves)),
            })
            .expect("target Llanowar Elves");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![gy_elves],
            })
            .expect("cast copy of Llanowar Elves");
        advance_to_prompt_or_empty_stack(&mut runner);

        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            0,
            "Llanowar Elves copy must NOT execute its activated mana ability on resolution"
        );
        let token_elf = runner
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|&id| id != hand_elves && runner.state().objects[&id].name == "Llanowar Elves")
            .expect("token copy of Llanowar Elves must enter the battlefield");
        assert!(runner.state().objects[&token_elf].is_token);
        assert!(!runner.state().objects[&token_elf].is_copy);
        assert_eq!(runner.state().objects[&gy_elves].zone, Zone::Exile);
    }

    // Part B: Prodigal Pyromancer (targeted activated ability) enters as token
    // without opening target selection or dealing damage on cast/resolution.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let pyro = sc
            .add_creature_to_graveyard(P0, "Prodigal Pyromancer", 1, 1)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            })
            .from_oracle_text(PRODIGAL_PYROMANCER)
            .id();
        let mut runner = sc.build();
        let p1_life_before = runner.state().players[1].life;

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(pyro)),
            })
            .expect("target Prodigal Pyromancer");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards { cards: vec![pyro] })
            .expect("cast copy of Prodigal Pyromancer");
        // Must go straight to Priority (NO CopyRetarget prompt from its activated ability!).
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "Prodigal Pyromancer copy must not open target selection for its activated ability, got {:?}",
            runner.state().waiting_for
        );
        advance_to_prompt_or_empty_stack(&mut runner);
        assert_eq!(runner.state().players[1].life, p1_life_before);
        let token_pyro = runner
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|&id| runner.state().objects[&id].name == "Prodigal Pyromancer")
            .expect("Prodigal Pyromancer token must enter battlefield");
        assert!(runner.state().objects[&token_pyro].is_token);
        assert_eq!(runner.state().objects[&pyro].zone, Zone::Exile);
    }

    // Part C: Elvish Visionary (ETB draw trigger) enters as token AND draws 1 card.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Forest", "Island"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let visionary = sc
            .add_creature_to_graveyard(P0, "Elvish Visionary", 1, 1)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            })
            .from_oracle_text(ELVISH_VISIONARY)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        let hand_after_cast = runner.state().players[0].hand.len();
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(visionary)),
            })
            .expect("target Elvish Visionary");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![visionary],
            })
            .expect("cast copy of Elvish Visionary");
        advance_to_prompt_or_empty_stack(&mut runner);

        assert_eq!(
            runner.state().players[0].hand.len(),
            hand_after_cast + 1,
            "Elvish Visionary token copy must trigger ETB draw"
        );
        let token_vis = runner
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|&id| runner.state().objects[&id].name == "Elvish Visionary")
            .expect("Elvish Visionary token must enter battlefield");
        assert!(runner.state().objects[&token_vis].is_token);
        assert_eq!(runner.state().objects[&visionary].zone, Zone::Exile);
    }
}

// ---------------------------------------------------------------------------
// Row 8: Aura permanent spell copies announce Enchant target & attach as token
// ---------------------------------------------------------------------------

#[test]
fn cast_copy_of_aura_announces_enchant_target_and_attaches_as_token() {
    // Part A: With two creatures on the battlefield, Pacifism copy opens
    // `WaitingFor::TargetSelection` and attaches as a token Aura.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let host = sc.add_creature(P1, "Hill Giant", 3, 3).id();
        let _other_creature = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let pacifism = sc
            .add_spell_to_graveyard(P0, "Pacifism", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant"], PACIFISM)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 1,
            })
            .id();
        let mut runner = sc.build();
        assert!(
            runner.state().objects[&pacifism]
                .keywords
                .iter()
                .any(|kw| matches!(kw, Keyword::Enchant(_))),
            "reach-guard: Pacifism must carry parsed Keyword::Enchant"
        );

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(pacifism)),
            })
            .expect("target Pacifism in graveyard");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![pacifism],
            })
            .expect("choose Pacifism copy to cast");

        // Must pause in TargetSelection offering the battlefield creatures (including Hill Giant).
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { target_slots, .. } => {
                assert_eq!(target_slots.len(), 1);
                assert!(target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(host)));
            }
            other => panic!("expected TargetSelection for Pacifism copy, got {other:?}"),
        }
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(host)),
            })
            .expect("announce Hill Giant as Pacifism Enchant target");
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());

        let token_aura = runner
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|&id| runner.state().objects[&id].name == "Pacifism")
            .expect("Pacifism token Aura must survive on battlefield attached to Hill Giant");
        let aura_obj = &runner.state().objects[&token_aura];
        assert!(aura_obj.is_token);
        assert!(!aura_obj.is_copy);
        assert_eq!(aura_obj.attached_to, Some(AttachTarget::Object(host)));
        assert_eq!(runner.state().objects[&pacifism].zone, Zone::Exile);
    }

    // Part B (Hostile): Enchantment Aura whose host filter has NO legal target
    // ("Enchant land" with zero lands on battlefield) is offered at choice time
    // (deferred target legality, CR 608.2g) and rejected cleanly when selected,
    // ceasing its ephemeral copy (CR 704.5e) with Wild Growth left in exile.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let land_aura = sc
            .add_spell_to_graveyard(P0, "Wild Growth", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant"], WILD_GROWTH)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            })
            .id();
        let mut runner = sc.build();
        assert!(
            runner.state().objects[&land_aura]
                .keywords
                .iter()
                .any(|kw| matches!(kw, Keyword::Enchant(_))),
            "reach-guard: Wild Growth must carry parsed Keyword::Enchant"
        );

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(land_aura)),
            })
            .expect("target Wild Growth in graveyard");
        advance_to_prompt_or_empty_stack(&mut runner);

        match &runner.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(cards, &vec![land_aura]);
            }
            other => panic!("expected ChooseFromZoneChoice offering Wild Growth, got {other:?}"),
        }
        runner
            .act(GameAction::SelectCards {
                cards: vec![land_aura],
            })
            .expect("selecting untargetable Wild Growth rejects cleanly");
        assert!(runner.state().stack.is_empty());
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "untargetable Aura copy must reject cleanly to Priority, got {:?}",
            runner.state().waiting_for
        );
        assert!(
            !runner.state().objects.values().any(|obj| obj.is_copy),
            "rejected ephemeral Wild Growth copy must cease to exist (CR 704.5e)"
        );
        assert_eq!(runner.state().objects[&land_aura].zone, Zone::Exile);
    }
}

// ---------------------------------------------------------------------------
// Row 9: {X} spell copies choose X = 0 for MV and resolution (CR 107.3b + 202.3e)
// ---------------------------------------------------------------------------

#[test]
fn cast_copy_of_x_spell_sets_x_to_zero_for_mv_and_resolution() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let blaze = sc
        .add_spell_to_graveyard(P0, "Blaze", false)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
            generic: 0,
        })
        .from_oracle_text(BLAZE)
        .id();
    let bear = sc
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mut runner = sc.build();
    let p1_life_before = runner.state().players[1].life;

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(blaze)),
        })
        .expect("target Blaze");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("target Grizzly Bears");
    advance_to_prompt_or_empty_stack(&mut runner);

    // Blaze counts as MV 1 (X=0 per CR 202.3e) + Grizzly Bears MV 2 = 3 <= 6.
    runner
        .act(GameAction::SelectCards {
            cards: vec![blaze, bear],
        })
        .expect("Blaze (MV 1) + Grizzly Bears (MV 2) fit within MV 6 budget");

    // Blaze opens TargetSelection for its "any target" slot with chosen_x == Some(0).
    let copy_id = match &runner.state().waiting_for {
        WaitingFor::TargetSelection { pending_cast, .. } => {
            assert_eq!(
                pending_cast.ability.chosen_x,
                Some(0),
                "CR 107.3b: Blaze copy cast without paying mana cost must choose X=0"
            );
            pending_cast.object_id
        }
        other => panic!("expected TargetSelection for Blaze copy, got {other:?}"),
    };
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target P1 with Blaze copy");
    assert_eq!(
        runner.state().objects[&copy_id].cost_x_paid,
        Some(0),
        "CR 107.3b: Blaze copy cast without paying mana cost must stamp cost_x_paid = Some(0)"
    );
    advance_to_prompt_or_empty_stack(&mut runner);

    assert_eq!(
        runner.state().players[1].life,
        p1_life_before,
        "Blaze copy cast with X=0 must deal 0 damage"
    );
    assert!(
        runner
            .state()
            .battlefield
            .iter()
            .any(|&id| runner.state().objects[&id].name == "Grizzly Bears"
                && runner.state().objects[&id].is_token),
        "Grizzly Bears copy must also resolve as a token"
    );
}

// ---------------------------------------------------------------------------
// Row 10: AI legal_actions & candidate_actions respect DistinctCardTypes & MV<=6
// ---------------------------------------------------------------------------

#[test]
fn ai_legal_actions_respect_distinct_card_types_and_mv_budget() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let mv4_artifact = sc
        .add_artifact_to_graveyard(P0, "Hedron Archive")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 4,
        })
        .id();
    let mv3_creature = sc
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 3,
        })
        .id();
    let mv2_creature = sc
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mv3_sorcery = sc
        .add_spell_to_graveyard(P0, "Divination", false)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .from_oracle_text(DIVINATION)
        .id();
    sc.with_library_top(P0, &["Island", "Swamp", "Forest"]);
    let mut runner = sc.build();

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);

    // Pick mv3_creature first so DistinctCardTypes prunes mv2_creature on slot 1.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(mv3_creature)),
        })
        .expect("pick Hill Giant");

    // Every legal action at TriggerTargetSelection must apply without error and
    // must never offer the pruned second mono-Creature.
    let target_actions = legal_actions(runner.state());
    assert!(!target_actions.is_empty());
    for action in &target_actions {
        assert!(
            !matches!(
                action,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(id)),
                } if *id == mv2_creature
            ),
            "legal_actions must not offer pruned second mono-Creature"
        );
        let mut clone = runner.state().clone();
        engine::game::engine::apply(&mut clone, P0, action.clone())
            .expect("every legal target action must be accepted by apply()");
    }

    // Finish targeting mv4_artifact and mv3_sorcery (MVs: 4, 4, 3).
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(mv4_artifact)),
        })
        .expect("pick Hedron Archive");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(mv3_sorcery)),
        })
        .expect("pick Divination");
    advance_to_prompt_or_empty_stack(&mut runner);

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { .. }
    ));

    // Every legal_actions AND candidate_actions SelectCards must satisfy sum(MV) <= 6
    // and be accepted by apply().
    let choice_legal = legal_actions(runner.state());
    let choice_candidates: Vec<GameAction> = candidate_actions(runner.state())
        .into_iter()
        .map(|c| c.action)
        .collect();
    assert!(!choice_legal.is_empty());
    assert!(!choice_candidates.is_empty());
    for action in choice_legal.iter().chain(choice_candidates.iter()) {
        if let GameAction::SelectCards { cards } = action {
            let sum_mv: u32 = cards
                .iter()
                .map(|id| runner.state().objects[id].effective_mana_value())
                .sum();
            assert!(
                sum_mv <= 6,
                "AI candidate {cards:?} exceeds MV 6 budget (sum={sum_mv})"
            );
        }
        let mut clone = runner.state().clone();
        engine::game::engine::apply(&mut clone, P0, action.clone())
            .expect("every AI choice action must be accepted by apply()");
    }
}

// ---------------------------------------------------------------------------
// Row F1: Deferred target legality — later copy targets earlier copy on stack
// (CR 608.2g + CR 707.12, Spelltwine 2012-07-01 ruling)
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_later_copy_targets_earlier_copy_on_stack() {
    // Sub-case A: empty stack, [Divination (Sorcery, 3), Counterspell (Instant, 2)].
    // Both are offered; selecting [divination, counterspell] commits Divination
    // onto the stack first, then Counterspell auto-targets the Divination copy
    // (sole legal spell target) and counters it -> P0 draws 0 cards.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp", "Forest"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let divination = sc
            .add_spell_to_graveyard(P0, "Divination", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            })
            .from_oracle_text(DIVINATION)
            .id();
        let counterspell = sc
            .add_spell_to_graveyard(P0, "Counterspell", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                generic: 0,
            })
            .from_oracle_text(COUNTERSPELL)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        let hand_after_cast = runner.state().players[0].hand.len();
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [divination, counterspell] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target GY card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);

        match &runner.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert!(cards.contains(&divination), "Divination offered");
                assert!(
                    cards.contains(&counterspell),
                    "Counterspell must be offered even on an empty stack (deferred target check)"
                );
            }
            other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
        }

        let res = runner
            .act(GameAction::SelectCards {
                cards: vec![divination, counterspell],
            })
            .expect("cast Divination then Counterspell targeting Divination");
        let spell_casts: Vec<ObjectId> = res
            .events
            .iter()
            .filter_map(|e| match e {
                GameEvent::SpellCast { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            spell_casts.len(),
            2,
            "both Divination and Counterspell copies must emit SpellCast"
        );
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(
            runner.state().players[0].hand.len(),
            hand_after_cast,
            "Counterspell copy countered Divination copy -> 0 cards drawn"
        );
    }

    // Sub-case B: [Ornithopter (0), Divination (3), Counterspell (2)] (total 5 <= 6).
    // Two earlier copies on stack -> Counterspell opens WaitingFor::TargetSelection
    // offering BOTH Ornithopter copy and Divination copy; choose Divination copy ->
    // Ornithopter enters as a token, Divination is countered (0 cards drawn).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp", "Forest"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let ornithopter = sc
            .add_creature_to_graveyard(P0, "Ornithopter", 0, 2)
            .as_artifact_creature()
            .with_subtypes(vec!["Thopter"])
            .with_mana_cost(ManaCost::generic(0))
            .from_oracle_text_with_keywords(&["Flying"], ORNITHOPTER)
            .id();
        let divination = sc
            .add_spell_to_graveyard(P0, "Divination", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            })
            .from_oracle_text(DIVINATION)
            .id();
        let counterspell = sc
            .add_spell_to_graveyard(P0, "Counterspell", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                generic: 0,
            })
            .from_oracle_text(COUNTERSPELL)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        let hand_after_cast = runner.state().players[0].hand.len();
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [ornithopter, divination, counterspell] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target GY card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);

        runner
            .act(GameAction::SelectCards {
                cards: vec![ornithopter, divination, counterspell],
            })
            .expect("cast Ornithopter, Divination, then prompt Counterspell");

        let div_copy = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { target_slots, .. } => {
                assert_eq!(target_slots.len(), 1);
                let legal = &target_slots[0].legal_targets;
                assert_eq!(
                    legal.len(),
                    2,
                    "both Ornithopter copy and Divination copy must be legal spell targets, got {legal:?}"
                );
                legal
                    .iter()
                    .find_map(|t| match t {
                        TargetRef::Object(id)
                            if runner.state().objects[id].name == "Divination" =>
                        {
                            Some(*id)
                        }
                        _ => None,
                    })
                    .expect("Divination copy must be offered as a legal target")
            }
            other => panic!("expected TargetSelection for Counterspell, got {other:?}"),
        };
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(div_copy)),
            })
            .expect("target Divination copy with Counterspell");
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(
            runner.state().players[0].hand.len(),
            hand_after_cast,
            "Divination copy was countered -> 0 cards drawn"
        );
        assert!(
            runner
                .state()
                .battlefield
                .iter()
                .any(|&id| runner.state().objects[&id].name == "Ornithopter"
                    && runner.state().objects[&id].is_token),
            "Ornithopter copy must resolve as a token"
        );
    }

    // Sub-case C (Control): casting [divination] alone draws 2 cards.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp", "Forest"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let divination = sc
            .add_spell_to_graveyard(P0, "Divination", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            })
            .from_oracle_text(DIVINATION)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        let hand_after_cast = runner.state().players[0].hand.len();
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(divination)),
            })
            .expect("target Divination");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![divination],
            })
            .expect("cast Divination alone");
        advance_to_prompt_or_empty_stack(&mut runner);
        assert_eq!(runner.state().players[0].hand.len(), hand_after_cast + 2);
    }

    // Sub-case D (Hostile reversed order): [counterspell, divination] rejects
    // Counterspell cleanly (ceasing its ephemeral copy, zero stray copies in exile)
    // and still casts Divination (+2 cards).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp", "Forest"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let divination = sc
            .add_spell_to_graveyard(P0, "Divination", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            })
            .from_oracle_text(DIVINATION)
            .id();
        let counterspell = sc
            .add_spell_to_graveyard(P0, "Counterspell", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                generic: 0,
            })
            .from_oracle_text(COUNTERSPELL)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        let hand_after_cast = runner.state().players[0].hand.len();
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [divination, counterspell] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target GY card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![counterspell, divination],
            })
            .expect("Counterspell rejects cleanly and Divination casts");
        assert!(
            !runner
                .state()
                .objects
                .values()
                .any(|obj| obj.is_copy && obj.zone == Zone::Exile),
            "rejected Counterspell copy must cease rather than linger in exile"
        );
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().players[0].hand.len(), hand_after_cast + 2);
    }
}

// ---------------------------------------------------------------------------
// Row F2: Mandatory additional costs on copies (CR 118.9d + CR 601.2h)
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_enforces_mandatory_additional_cost_on_thrill_of_possibility() {
    // Part A (empty hand): Thrill of Possibility rejected cleanly, copy ceases,
    // 0 cards drawn, zero SpellCast for Thrill.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp", "Forest"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let thrill = sc
            .add_spell_to_graveyard(P0, "Thrill of Possibility", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .from_oracle_text(THRILL_OF_POSSIBILITY)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        assert!(
            runner.state().players[0].hand.is_empty(),
            "reach-guard: P0 has 0 cards in hand after casting Uldaros"
        );
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(thrill)),
            })
            .expect("target Thrill of Possibility");
        advance_to_prompt_or_empty_stack(&mut runner);
        let res = runner
            .act(GameAction::SelectCards {
                cards: vec![thrill],
            })
            .expect("unpayable Thrill rejects cleanly");
        assert!(
            !res.events
                .iter()
                .any(|e| matches!(e, GameEvent::SpellCast { .. })),
            "unpayable Thrill must not emit SpellCast"
        );
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(
            !runner.state().objects.values().any(|obj| obj.is_copy),
            "rejected ephemeral Thrill copy must cease to exist"
        );
        assert!(runner.state().players[0].hand.is_empty());
    }

    // Part B1 (1 card in hand: Forest): DiscardCostSelection::Forced auto-discards
    // the sole eligible card cleanly -> Forest in graveyard, 2 cards drawn.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp", "Mountain"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let forest = sc.add_land_to_hand(P0, "Forest").id();
        let thrill = sc
            .add_spell_to_graveyard(P0, "Thrill of Possibility", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .from_oracle_text(THRILL_OF_POSSIBILITY)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(thrill)),
            })
            .expect("target Thrill");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![thrill],
            })
            .expect("sole card in hand auto-discards to pay Thrill");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "1-card forced discard commits Thrill directly onto the stack, got {:?}",
            runner.state().waiting_for
        );
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
        assert_eq!(
            runner.state().players[0].hand.len(),
            2,
            "P0 auto-discarded Forest and drew 2 cards"
        );
    }

    // Part B2 (2 cards in hand: Forest + Island): opens PayCost offering both ->
    // discard Forest -> keep Island + draw 2 (3 cards in hand).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Plains", "Swamp", "Mountain"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let forest = sc.add_land_to_hand(P0, "Forest").id();
        let island = sc.add_land_to_hand(P0, "Island").id();
        let thrill = sc
            .add_spell_to_graveyard(P0, "Thrill of Possibility", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .from_oracle_text(THRILL_OF_POSSIBILITY)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(thrill)),
            })
            .expect("target Thrill");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![thrill],
            })
            .expect("selecting Thrill with 2 cards in hand opens PayCost");
        match &runner.state().waiting_for {
            WaitingFor::PayCost { choices, .. } => {
                assert!(choices.contains(&forest), "PayCost must offer Forest");
                assert!(choices.contains(&island), "PayCost must offer Island");
            }
            other => panic!("expected PayCost for Thrill discard, got {other:?}"),
        }
        runner
            .act(GameAction::SelectCards {
                cards: vec![forest],
            })
            .expect("discard Forest to pay Thrill additional cost");
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&island].zone, Zone::Hand);
        assert_eq!(
            runner.state().players[0].hand.len(),
            3,
            "P0 discarded Forest, kept Island, and drew 2 cards"
        );
    }

    // Part C (CancelCast at PayCost with 2 cards in hand): both cards stay in
    // hand, copy ceases, empty stack.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Plains", "Swamp"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let forest = sc.add_land_to_hand(P0, "Forest").id();
        let island = sc.add_land_to_hand(P0, "Island").id();
        let thrill = sc
            .add_spell_to_graveyard(P0, "Thrill of Possibility", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .from_oracle_text(THRILL_OF_POSSIBILITY)
            .id();
        let mut runner = sc.build();

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(thrill)),
            })
            .expect("target Thrill");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![thrill],
            })
            .expect("open PayCost");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost { .. }
        ));
        runner
            .act(GameAction::CancelCast)
            .expect("CancelCast aborts Thrill cleanly");
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().objects[&forest].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&island].zone, Zone::Hand);
        assert!(
            !runner.state().objects.values().any(|obj| obj.is_copy),
            "cancelled ephemeral Thrill copy must cease to exist"
        );
    }
}

// ---------------------------------------------------------------------------
// Row B3(e): Cancelling a commit-time-cost copy preserves full total-MV budget
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_cancelling_commit_time_cost_copy_preserves_budget() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let forest = sc.add_land_to_hand(P0, "Forest").id();
    let _island = sc.add_land_to_hand(P0, "Island").id();
    let bear = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let thrill = sc
        .add_spell_to_graveyard(P0, "Thrill of Possibility", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .from_oracle_text(THRILL_OF_POSSIBILITY)
        .id();
    let alive_well = sc.add_spell_to_graveyard(P0, "Alive", false).id();
    let pacifism = sc
        .add_spell_to_graveyard(P0, "Pacifism", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], PACIFISM)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id();
    let mut runner = sc.build();
    let alive_face = build_split_face(
        "Alive",
        CoreType::Sorcery,
        ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Green],
        },
        ALIVE,
    );
    let well_face = build_split_face(
        "Well",
        CoreType::Sorcery,
        ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::White],
        },
        WELL,
    );
    attach_split_card(&mut runner, alive_well, &alive_face, &well_face, true);

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);
    for card in [thrill, alive_well, pacifism] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(card)),
            })
            .expect("target GY card");
    }
    advance_to_prompt_or_empty_stack(&mut runner);

    // Min sum = 2 (Thrill) + 1 (Well) + 2 (Pacifism) = 5 <= 6.
    runner
        .act(GameAction::SelectCards {
            cards: vec![thrill, alive_well, pacifism],
        })
        .expect("select [thrill, alive_well, pacifism]");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
        "Thrill must pause at PayCost, got {:?}",
        runner.state().waiting_for
    );

    // CancelCast Thrill: budget must remain 6 (NOT 4), so Alive (4) + Pacifism (2) both fit!
    runner
        .act(GameAction::CancelCast)
        .expect("CancelCast Thrill preserves budget 6");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ),
        "Alive // Well must open ModalFaceChoice with both halves legal under budget 6, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseModalFace { back_face: false })
        .expect("choose Alive (MV 4, budget 6 -> 2)");
    // Pacifism (MV 2 <= 2) auto-targets sole creature `bear` or prompts if multiple (Uldaros + bear = 2!).
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear)),
            })
            .expect("attach Pacifism to Grizzly Bears");
    }
    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(
        runner
            .state()
            .battlefield
            .iter()
            .any(|&id| runner.state().objects[&id].name == "Centaur"
                && runner.state().objects[&id].is_token),
        "Alive must create 3/3 Centaur token"
    );
    let token_pacifism = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|&id| {
            runner.state().objects[&id].name == "Pacifism" && runner.state().objects[&id].is_token
        })
        .expect("Pacifism (MV 2) must resolve because cancelled Thrill deducted 0 from budget 6");
    assert_eq!(
        runner.state().objects[&token_pacifism].attached_to,
        Some(AttachTarget::Object(bear))
    );
    assert_eq!(runner.state().objects[&forest].zone, Zone::Hand);
    assert!(
        !runner.state().objects.values().any(|obj| obj.is_copy),
        "zero stray copies in exile"
    );
}

// ---------------------------------------------------------------------------
// Row B1: Permanent copy keeps printed replacement effects (CR 707.2)
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_copied_permanent_keeps_printed_replacement_effect() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let powerstone = sc
        .add_artifact_to_graveyard(P0, "Worn Powerstone")
        .with_mana_cost(ManaCost::generic(3))
        .from_oracle_text(WORN_POWERSTONE)
        .id();
    let mut runner = sc.build();

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(powerstone)),
        })
        .expect("target Worn Powerstone");
    advance_to_prompt_or_empty_stack(&mut runner);
    runner
        .act(GameAction::SelectCards {
            cards: vec![powerstone],
        })
        .expect("cast copy of Worn Powerstone");
    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    let token_stone = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|&id| runner.state().objects[&id].name == "Worn Powerstone")
        .expect("Worn Powerstone token copy must enter battlefield");
    assert!(runner.state().objects[&token_stone].is_token);
    assert!(
        runner.state().objects[&token_stone].tapped,
        "CR 707.2: Worn Powerstone copy must retain printed enters-tapped replacement effect"
    );
}

// ---------------------------------------------------------------------------
// Row F3: Split-card TotalManaValue budget counts only the cast half
// (CR 202.3d + CR 709.3a + CR 709.3c)
// ---------------------------------------------------------------------------

#[test]
fn uldaros_theorix_split_card_budget_counts_only_cast_half() {
    let fire_face = build_split_face(
        "Fire",
        CoreType::Instant,
        ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        },
        FIRE,
    );
    let ice_face = build_split_face(
        "Ice",
        CoreType::Instant,
        ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        },
        ICE,
    );
    let alive_face = build_split_face(
        "Alive",
        CoreType::Sorcery,
        ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Green],
        },
        ALIVE,
    );
    let well_face = build_split_face(
        "Well",
        CoreType::Sorcery,
        ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::White],
        },
        WELL,
    );

    // Part A & C & E: Hedron Archive (4) + Fire // Ice (Fire=2, Ice=2) + Divination (3).
    // Verify AI legal_actions/candidate_actions include [hedron, fire_ice] and exclude
    // [hedron, divination]; reject over-budget [hedron, divination]; cast Hedron + Fire (total 6).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let hedron = sc
            .add_artifact_to_graveyard(P0, "Hedron Archive")
            .with_mana_cost(ManaCost::generic(4))
            .from_oracle_text(HEDRON_ARCHIVE)
            .id();
        let fire_ice = sc.add_spell_to_graveyard(P0, "Fire", true).id();
        let divination = sc
            .add_spell_to_graveyard(P0, "Divination", false)
            .with_mana_cost(ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Blue],
            })
            .from_oracle_text(DIVINATION)
            .id();
        let mut runner = sc.build();
        attach_split_card(&mut runner, fire_ice, &fire_face, &ice_face, false);
        let p1_life_before = runner.state().players[1].life;

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [hedron, fire_ice, divination] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target GY card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));

        // Part E (AI): legal_actions & candidate_actions include [hedron, fire_ice]
        // and exclude [hedron, divination].
        let has_pair = |actions: &[GameAction], a: ObjectId, b: ObjectId| {
            actions.iter().any(|act| match act {
                GameAction::SelectCards { cards } if cards.len() == 2 => {
                    cards.contains(&a) && cards.contains(&b)
                }
                _ => false,
            })
        };
        let ai_legal = legal_actions(runner.state());
        let ai_cand: Vec<GameAction> = candidate_actions(runner.state())
            .into_iter()
            .map(|c| c.action)
            .collect();
        assert!(
            has_pair(&ai_legal, hedron, fire_ice),
            "legal_actions must include [hedron, fire_ice] (4 + 2 = 6)"
        );
        assert!(
            has_pair(&ai_cand, hedron, fire_ice),
            "candidate_actions must include [hedron, fire_ice] (4 + 2 = 6)"
        );
        assert!(
            !has_pair(&ai_legal, hedron, divination),
            "legal_actions must exclude [hedron, divination] (4 + 3 = 7 > 6)"
        );
        assert!(
            !has_pair(&ai_cand, hedron, divination),
            "candidate_actions must exclude [hedron, divination] (4 + 3 = 7 > 6)"
        );

        // Part C: Over-budget [hedron, divination] rejected.
        assert!(
            runner
                .act(GameAction::SelectCards {
                    cards: vec![hedron, divination],
                })
                .is_err(),
            "Hedron Archive (4) + Divination (3) = 7 > 6 must be rejected"
        );

        // Part A: Select [hedron, fire_ice] -> Hedron commits (6 -> 2), Fire // Ice opens ModalFaceChoice -> choose Fire (2).
        runner
            .act(GameAction::SelectCards {
                cards: vec![hedron, fire_ice],
            })
            .expect("Hedron (4) + Fire // Ice (2) fits MV <= 6");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ModalFaceChoice { .. }
            ),
            "Fire // Ice must open ModalFaceChoice with both halves legal under remaining budget 2, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseModalFace { back_face: false })
            .expect("choose Fire (MV 2)");
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { target_slots, .. } => {
                assert_eq!(
                    target_slots.len(),
                    2,
                    "Fire has 1 required + 1 optional target slot"
                );
                assert!(!target_slots[0].optional);
                assert!(target_slots[1].optional);
            }
            other => panic!(
                "Fire (divided among 1 or 2 targets) must open TargetSelection, got {other:?}"
            ),
        }
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("target P1 with Fire (slot 0)");
        runner
            .act(GameAction::ChooseTarget { target: None })
            .expect("decline optional second target for Fire (slot 1)");
        match &runner.state().waiting_for {
            WaitingFor::DistributeAmong { total, targets, .. } => {
                assert_eq!(*total, 2);
                assert_eq!(targets, &[TargetRef::Player(P1)]);
            }
            other => panic!("Fire must open DistributeAmong after target selection, got {other:?}"),
        }
        runner
            .act(GameAction::DistributeAmong {
                distribution: vec![(TargetRef::Player(P1), 2)],
            })
            .expect("distribute 2 damage to P1 with Fire");
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().players[1].life, p1_life_before - 2);
        let token_hedron = runner
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|&id| runner.state().objects[&id].name == "Hedron Archive")
            .expect("Hedron Archive token must enter battlefield");
        assert!(runner.state().objects[&token_hedron].is_token);
        assert!(
            !runner.state().objects[&token_hedron].tapped,
            "paired reach-guard for B1: Hedron Archive enters untapped"
        );
    }

    // Part B: Hedron Archive (4) + Fire // Ice -> choose Ice (2), taps target permanent & draws 1 card.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp"]);
        let bear = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let hedron = sc
            .add_artifact_to_graveyard(P0, "Hedron Archive")
            .with_mana_cost(ManaCost::generic(4))
            .from_oracle_text(HEDRON_ARCHIVE)
            .id();
        let fire_ice = sc.add_spell_to_graveyard(P0, "Fire", true).id();
        let mut runner = sc.build();
        attach_split_card(&mut runner, fire_ice, &fire_face, &ice_face, false);

        cast_from_hand(&mut runner, uldaros);
        let hand_after_cast = runner.state().players[0].hand.len();
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [hedron, fire_ice] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target GY card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![hedron, fire_ice],
            })
            .expect("select [hedron, fire_ice]");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ));
        runner
            .act(GameAction::ChooseModalFace { back_face: true })
            .expect("choose Ice (MV 2)");
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(bear)),
                })
                .expect("tap Grizzly Bears with Ice");
        }
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(
            runner.state().objects[&bear].tapped,
            "Ice tapped Grizzly Bears"
        );
        assert_eq!(
            runner.state().players[0].hand.len(),
            hand_after_cast + 1,
            "Ice drew a card"
        );
    }

    // Part D: Alive // Well asymmetric halves (Alive=4, Well=1) in BOTH orders.
    // D1: [hedron_archive (4), alive_well] -> remaining budget 2 -> Well (1) auto-elected!
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let hedron = sc
            .add_artifact_to_graveyard(P0, "Hedron Archive")
            .with_mana_cost(ManaCost::generic(4))
            .from_oracle_text(HEDRON_ARCHIVE)
            .id();
        let alive_well = sc.add_spell_to_graveyard(P0, "Alive", false).id();
        let mut runner = sc.build();
        attach_split_card(&mut runner, alive_well, &alive_face, &well_face, true);
        let p0_life_before = runner.state().players[0].life;

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [hedron, alive_well] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target GY card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![hedron, alive_well],
            })
            .expect("Hedron (4) leaves budget 2 -> auto-elects Well (1)");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "with only Well (1 <= 2) legal, ModalFaceChoice must NOT open; got {:?}",
            runner.state().waiting_for
        );
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            runner.state().players[0].life,
            p0_life_before + 2,
            "Well gained 2 life for Uldaros Theorix (1 creature)"
        );
        assert!(
            runner
                .state()
                .battlefield
                .iter()
                .any(|&id| runner.state().objects[&id].name == "Hedron Archive"
                    && runner.state().objects[&id].is_token),
            "Hedron Archive token entered"
        );
    }

    // D2: [alive_well, hedron_archive] -> choosing Alive (4) deducts 6 -> 2 at commit
    // and rejects Hedron Archive (4 > 2) cleanly with zero stray copies.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let hedron = sc
            .add_artifact_to_graveyard(P0, "Hedron Archive")
            .with_mana_cost(ManaCost::generic(4))
            .from_oracle_text(HEDRON_ARCHIVE)
            .id();
        let alive_well = sc.add_spell_to_graveyard(P0, "Alive", false).id();
        let mut runner = sc.build();
        attach_split_card(&mut runner, alive_well, &alive_face, &well_face, true);

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [hedron, alive_well] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target GY card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![alive_well, hedron],
            })
            .expect("Alive // Well opens ModalFaceChoice under budget 6");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ));
        runner
            .act(GameAction::ChooseModalFace { back_face: false })
            .expect("choose Alive (4) -> deducts 6->2 -> rejects Hedron Archive (4)");
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(
            runner
                .state()
                .battlefield
                .iter()
                .any(|&id| runner.state().objects[&id].name == "Centaur"
                    && runner.state().objects[&id].is_token),
            "Alive created 3/3 Centaur token"
        );
        assert!(
            !runner
                .state()
                .battlefield
                .iter()
                .any(|&id| runner.state().objects[&id].name == "Hedron Archive"),
            "Hedron Archive (MV 4 > remaining budget 2) must be rejected"
        );
        assert!(
            !runner.state().objects.values().any(|obj| obj.is_copy),
            "rejected Hedron Archive copy must cease to exist"
        );
    }
}

// ---------------------------------------------------------------------------
// Round 2 F1, F2, F3 Regressions
// ---------------------------------------------------------------------------

const MIND_GRIND: &str = "Each opponent reveals cards from the top of their library until they reveal X land cards, then puts all cards revealed this way into their graveyard. X can't be 0.";
const THIEVING_SKYDIVER: &str = "Kicker {X}. X can't be 0. (You may pay an additional {X} as you cast this spell.)\nFlying\nWhen this creature enters, if it was kicked, gain control of target artifact with mana value X or less. If that artifact is an Equipment, attach it to this creature.";
const BEANSTALK_GIANT_FRONT: &str =
    "Beanstalk Giant's power and toughness are each equal to the number of lands you control.";
const FERTILE_FOOTSTEPS: &str =
    "Search your library for a basic land card, put it onto the battlefield, then shuffle. (Then exile this card. You may cast the creature later from exile.)";
const BONECRUSHER_GIANT_FRONT: &str =
    "Whenever this creature becomes the target of a spell, this creature deals 2 damage to that spell's controller.";
const STOMP: &str = "Damage can't be prevented this turn. Stomp deals 2 damage to any target.";
const COLOSSUS_OF_AKROS: &str = "Defender, indestructible\n{10}: Monstrosity 10. (If this creature isn't monstrous, put ten +1/+1 counters on it and it becomes monstrous.)\nAs long as this creature is monstrous, it has trample and can attack as though it didn't have defender.";
const INVASION_OF_FIORA: &str = "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen this Siege enters, choose one or both —\n• Destroy all legendary creatures.\n• Destroy all nonlegendary creatures.";
const GHALTA_PRIMAL_HUNGER: &str = "This spell costs {X} less to cast, where X is the total power of creatures you control.\nTrample (This creature can deal excess combat damage to the player or planeswalker it's attacking.)";
const ONE_WITH_THE_MULTIVERSE: &str = "You may look at the top card of your library any time.\nYou may play lands and cast spells from the top of your library.\nOnce during each of your turns, you may cast a spell from your hand or the top of your library without paying its mana cost.";
const MAGMA_OPUS: &str = "Magma Opus deals 4 damage divided as you choose among any number of targets. Tap two target permanents. Create a 4/4 blue and red Elemental creature token. Draw two cards.\n{U/R}{U/R}, Discard this card: Create a Treasure token.";
const ALL_IS_DUST: &str =
    "Each player sacrifices all permanents they control that are one or more colors.";
const UGIN_THE_SPIRIT_DRAGON: &str = "[+2]: Ugin deals 3 damage to any target.\n[−X]: Exile each permanent with mana value X or less that's one or more colors.\n[−10]: You gain 7 life, draw seven cards, then put up to seven permanent cards from your hand onto the battlefield.";
const ENTER_THE_INFINITE: &str = "Draw cards equal to the number of cards in your library, then put a card from your hand on top of your library. You have no maximum hand size until your next turn.";

fn build_adventure_creature_face(
    name: &str,
    subtypes: &[&str],
    mana_cost: ManaCost,
    oracle_text: &str,
    pt: (i32, i32),
) -> CardFace {
    let subtype_strings: Vec<String> = subtypes.iter().map(|s| (*s).to_string()).collect();
    let parsed = parse_oracle_text(
        oracle_text,
        name,
        &[],
        &["Creature".to_string()],
        &subtype_strings,
    );
    CardFace {
        name: name.to_string(),
        mana_cost,
        card_type: CardType {
            core_types: vec![CoreType::Creature],
            subtypes: subtype_strings,
            ..Default::default()
        },
        power: Some(engine::types::ability::PtValue::Fixed(pt.0)),
        toughness: Some(engine::types::ability::PtValue::Fixed(pt.1)),
        oracle_text: Some(oracle_text.to_string()),
        keywords: parsed.extracted_keywords,
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        additional_cost: parsed.additional_cost,
        casting_restrictions: parsed.casting_restrictions,
        ..Default::default()
    }
}

fn build_adventure_spell_face(
    name: &str,
    core_type: CoreType,
    mana_cost: ManaCost,
    oracle_text: &str,
) -> CardFace {
    let type_name = match core_type {
        CoreType::Instant => "Instant",
        CoreType::Sorcery => "Sorcery",
        other => panic!("unexpected Adventure spell core type: {other:?}"),
    };
    let parsed = parse_oracle_text(
        oracle_text,
        name,
        &[],
        &[type_name.to_string()],
        &["Adventure".to_string()],
    );
    CardFace {
        name: name.to_string(),
        mana_cost,
        card_type: CardType {
            core_types: vec![core_type],
            subtypes: vec!["Adventure".to_string()],
            ..Default::default()
        },
        oracle_text: Some(oracle_text.to_string()),
        keywords: parsed.extracted_keywords,
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        additional_cost: parsed.additional_cost,
        casting_restrictions: parsed.casting_restrictions,
        ..Default::default()
    }
}

fn attach_adventure_card(runner: &mut GameRunner, id: ObjectId, front: &CardFace, back: &CardFace) {
    let obj = runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("adventure card exists");
    apply_card_face_to_object(obj, front);
    let mut back_data = BackFaceData::default();
    apply_card_face_to_back_face(&mut back_data, back);
    back_data.layout_kind = Some(LayoutKind::Adventure);
    obj.back_face = Some(back_data);
}

/// Row F1-1 (CR 107.3b + CR 601.2b + CR 601.2e + Mind Grind ruling 2013-01-24):
/// Uldaros Theorix cannot cast a free copy of Mind Grind (`{X}{U}{B}`, `"X can't be 0."`):
/// zero `SpellCast` events are emitted for Mind Grind, its copy ceases cleanly without
/// consuming budget, and a sibling copy (`Opt`) in the same batch still casts & resolves.
/// Hostile sibling 1 (`Thieving Skydiver`, `{1}{U}`, `"Kicker {X}. X can't be 0."`):
/// has no `{X}` in its mana cost, so it casts free unkicked as a 2/1 token.
/// Hostile sibling 2 (`Blaze`, `{X}{R}`, no floor): casts free with `X = 0`.
#[test]
fn uldaros_theorix_rejects_mind_grind_free_copy_and_casts_sibling() {
    // Part A: Mind Grind + Opt in Uldaros batch.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        sc.with_library_top(P0, &["Island", "Swamp"]);
        sc.with_library_top(P1, &["Forest", "Mountain"]);
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let mind_grind = sc
            .add_spell_to_graveyard(P0, "Mind Grind", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Blue, ManaCostShard::Black],
                generic: 0,
            })
            .from_oracle_text(MIND_GRIND)
            .id();
        let opt = sc
            .add_spell_to_graveyard(P0, "Opt", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 0,
            })
            .from_oracle_text(OPT)
            .id();
        let mut runner = sc.build();

        // Positive reach-guard: Mind Grind parsed with `min_x_value == 1`.
        assert_eq!(
            runner.state().objects[&mind_grind]
                .abilities
                .first()
                .map(|a| a.min_x_value),
            Some(1),
            "reach-guard: Mind Grind must parse 'X can't be 0.' as min_x_value == 1"
        );

        cast_from_hand(&mut runner, uldaros);
        let hand_after_cast = runner.state().players[0].hand.len();
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [mind_grind, opt] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target graveyard card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);

        // Positive reach-guard: Mind Grind (off-stack MV 2) + Opt (MV 1) = 3 <= 6
        // both appear in ChooseFromZoneChoice.
        let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
            panic!(
                "expected ChooseFromZoneChoice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert!(cards.contains(&mind_grind));
        assert!(cards.contains(&opt));

        let result = runner
            .act(GameAction::SelectCards {
                cards: vec![mind_grind, opt],
            })
            .expect("selecting [mind_grind, opt] must succeed and reject Mind Grind cleanly");
        assert!(
            !result.events.iter().any(|ev| matches!(
                ev,
                GameEvent::SpellCast { object_id, .. }
                    if runner.state().objects.get(object_id).is_some_and(|o| o.name == "Mind Grind")
            )),
            "CR 107.3b: Mind Grind must emit zero SpellCast events on free copy cast"
        );

        // Resolve Opt (handle Scry 1 prompt).
        for _ in 0..40 {
            match &runner.state().waiting_for {
                WaitingFor::ScryChoice { .. } => {
                    runner
                        .act(GameAction::SelectCards { cards: vec![] })
                        .expect("keep scried card on top");
                }
                WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
                _ => break,
            }
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(
            !runner.state().objects.values().any(|obj| obj.is_copy),
            "rejected Mind Grind copy and resolved Opt copy must both cease to exist"
        );
        assert_eq!(
            runner.state().players[0].hand.len(),
            hand_after_cast + 1,
            "sibling Opt copy must still cast and draw a card"
        );
        assert!(
            runner.state().players[1].graveyard.is_empty(),
            "Mind Grind must never resolve or mill P1"
        );
    }

    // Part B: Hostile sibling 1 (`Thieving Skydiver`, `{1}{U}`, `Kicker {X}. X can't be 0.`)
    // + Hostile sibling 2 (`Blaze`, `{X}{R}`, no floor) both remain legally castable for free.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let skydiver = sc
            .add_creature_to_graveyard(P0, "Thieving Skydiver", 2, 1)
            .with_subtypes(vec!["Merfolk", "Rogue"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 1,
            })
            .from_oracle_text(THIEVING_SKYDIVER)
            .id();
        let blaze = sc
            .add_spell_to_graveyard(P0, "Blaze", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Red],
                generic: 0,
            })
            .from_oracle_text(BLAZE)
            .id();
        let mut runner = sc.build();
        let p1_life_before = runner.state().players[1].life;

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [skydiver, blaze] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target graveyard card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![skydiver, blaze],
            })
            .expect("Thieving Skydiver unkicked (MV 2) + Blaze (MV 1) = 3 <= 6");

        // Decline optional Kicker on Thieving Skydiver if offered, target P1 with Blaze, then resolve.
        let mut blaze_copies_cast = 0;
        for _ in 0..40 {
            match &runner.state().waiting_for {
                WaitingFor::OptionalCostChoice { .. } => {
                    runner
                        .act(GameAction::DecideOptionalCost { index: 1 })
                        .expect("cast Thieving Skydiver unkicked");
                }
                WaitingFor::TargetSelection { pending_cast, .. } => {
                    assert_eq!(
                        pending_cast.ability.chosen_x,
                        Some(0),
                        "CR 107.3b: the free Blaze copy must choose X = 0"
                    );
                    let copy_id = pending_cast.object_id;
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Player(P1)),
                        })
                        .expect("target P1 with Blaze");
                    assert_eq!(
                        runner.state().objects[&copy_id].cost_x_paid,
                        Some(0),
                        "CR 107.3b: the committed Blaze copy records X = 0"
                    );
                    blaze_copies_cast += 1;
                }
                WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
                _ => break,
            }
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(
            runner
                .state()
                .battlefield
                .iter()
                .any(|&id| runner.state().objects[&id].name == "Thieving Skydiver"
                    && runner.state().objects[&id].is_token),
            "CR 107.3b hostile sibling: Thieving Skydiver (no {{X}} in mana cost) must cast free unkicked as a token"
        );
        assert_eq!(blaze_copies_cast, 1, "the Blaze copy must be cast");
        assert_eq!(
            runner.state().players[1].life,
            p1_life_before,
            "Blaze cast free with X = 0 deals 0 damage"
        );
    }
}

/// Row F2-1 (CR 716.2b + CR 716.3 + CR 716.3a + CR 716.3d + CR 704.5e):
/// With `Beanstalk Giant // Fertile Footsteps` (7 // 3) + `Divination` (3) +
/// `Hedron Archive` (4) in graveyard under Uldaros (budget <= 6):
/// - Over-budget `[beanstalk, hedron_archive]` (3 + 4 = 7 > 6) is rejected.
/// - `[beanstalk, divination]` (3 + 3 = 6) auto-casts Fertile Footsteps without
///   opening `ModalFaceChoice` (Giant MV 7 > 6 is refused), deducts 3 leaving 3
///   for Divination, puts a basic land onto the battlefield, draws 2 cards, and
///   the exiled Adventure copy ceases via SBA (CR 704.5e) with NO AdventureCreature
///   permission on the original exiled Beanstalk Giant.
#[test]
fn uldaros_theorix_casts_fertile_footsteps_for_three_and_refuses_giant() {
    let giant_face = build_adventure_creature_face(
        "Beanstalk Giant",
        &["Giant"],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 6,
        },
        BEANSTALK_GIANT_FRONT,
        (0, 0),
    );
    let footsteps_face = build_adventure_spell_face(
        "Fertile Footsteps",
        CoreType::Sorcery,
        ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        },
        FERTILE_FOOTSTEPS,
    );

    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    sc.with_library_top(P0, &["Island", "Swamp", "Forest"]);
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let beanstalk = sc
        .add_creature_to_graveyard(P0, "Beanstalk Giant", 0, 0)
        .id();
    let divination = sc
        .add_spell_to_graveyard(P0, "Divination", false)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .from_oracle_text(DIVINATION)
        .id();
    let hedron = sc
        .add_artifact_to_graveyard(P0, "Hedron Archive")
        .with_mana_cost(ManaCost::generic(4))
        .from_oracle_text(HEDRON_ARCHIVE)
        .id();
    let mut runner = sc.build();
    attach_adventure_card(&mut runner, beanstalk, &giant_face, &footsteps_face);

    // Ensure the Forest in library has Basic supertype so Fertile Footsteps finds it.
    let forest_id = runner.state().players[0]
        .library
        .iter()
        .copied()
        .find(|&id| runner.state().objects[&id].name == "Forest")
        .expect("Forest in library");
    {
        let forest_obj = runner.state_mut().objects.get_mut(&forest_id).unwrap();
        forest_obj.card_types.supertypes = vec![engine::types::card_type::Supertype::Basic];
        forest_obj.base_card_types.supertypes = vec![engine::types::card_type::Supertype::Basic];
        forest_obj.card_types.core_types = vec![CoreType::Land];
        forest_obj.base_card_types.core_types = vec![CoreType::Land];
        forest_obj.card_types.subtypes = vec!["Forest".to_string()];
        forest_obj.base_card_types.subtypes = vec!["Forest".to_string()];
    }

    cast_from_hand(&mut runner, uldaros);
    let hand_after_cast = runner.state().players[0].hand.len();
    advance_to_prompt_or_empty_stack(&mut runner);
    for card in [beanstalk, divination, hedron] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(card)),
            })
            .expect("target graveyard card");
    }
    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { .. }
    ));

    // Hostile over-budget: Fertile Footsteps (3) + Hedron Archive (4) = 7 > 6 must be rejected.
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![beanstalk, hedron],
            })
            .is_err(),
        "Fertile Footsteps (3) + Hedron Archive (4) = 7 > 6 must be rejected"
    );

    // Accept [beanstalk, divination] (3 + 3 = 6 <= 6): Fertile Footsteps auto-casts without ModalFaceChoice.
    runner
        .act(GameAction::SelectCards {
            cards: vec![beanstalk, divination],
        })
        .expect("Fertile Footsteps (3) + Divination (3) = 6 <= 6 must succeed");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ),
        "only Fertile Footsteps fits budget 6 (Giant MV 7 refused), so ModalFaceChoice must NOT open"
    );
    assert!(
        runner
            .state()
            .resolved_rules_journal
            .entries()
            .iter()
            .any(|entry| matches!(
                &entry.command,
                Some(ResolvedRulesCommand::ObjectProvenance(command))
                    if matches!(
                        &command.edit,
                        ObjectProvenanceEdit::Cast { old, new }
                            if !old.cast_face_committed && new.cast_face_committed
                    )
            )),
        "the automatic Fertile Footsteps election must journal its face commitment"
    );

    // Resolve Divination + Fertile Footsteps (handling SearchChoice for the basic Forest).
    for _ in 0..40 {
        match &runner.state().waiting_for {
            WaitingFor::SearchChoice { .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![forest_id],
                    })
                    .expect("select Forest for Fertile Footsteps");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => break,
        }
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner.state().objects[&forest_id].zone,
        Zone::Battlefield,
        "reach-guard: Fertile Footsteps put basic Forest onto the battlefield"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_after_cast + 2,
        "reach-guard: Divination resolved and drew 2 cards"
    );
    assert!(
        !runner
            .state()
            .battlefield
            .iter()
            .any(|&id| runner.state().objects[&id].name == "Beanstalk Giant"),
        "Beanstalk Giant (MV 7) must never enter the battlefield"
    );
    assert!(
        !runner.state().objects.values().any(|obj| obj.is_copy),
        "CR 704.5e + Adventure ruling 2019-10-04: resolved Adventure copy ceases to exist in exile"
    );
    assert!(
        !runner.state().objects[&beanstalk]
            .casting_permissions
            .iter()
            .any(|p| matches!(
                p,
                engine::types::ability::CastingPermission::AdventureCreature
            )),
        "original Beanstalk Giant exiled by Uldaros has NO AdventureCreature permission"
    );
}

/// Row F2-2 (CR 716.3 + CR 716.3a + CR 716.3d + CR 704.5e + CR 734.1):
/// With `Bonecrusher Giant // Stomp` (3 // 2) under Uldaros (budget <= 6):
/// - Both faces fit <= 6, so `WaitingFor::ModalFaceChoice` opens with BOTH
///   `ChooseModalFace { back_face: false }` and `ChooseModalFace { back_face: true }` legal.
/// - Subcase A (`back_face: false`): Bonecrusher Giant enters as a 4/3 token (deducts 3).
/// - Subcase B (`back_face: true`): Stomp deals 2 damage to P1, deducts 2 leaving 4 so
///   4-MV `Hedron Archive` also casts as a token, and Stomp copy ceases via SBA.
/// - Subcase C (hostile cancel): choosing Stomp then `CancelCast` during `TargetSelection`
///   ceases the copy cleanly and leaves zero stray copies.
#[test]
fn uldaros_theorix_offers_both_bonecrusher_giant_and_stomp() {
    let giant_face = build_adventure_creature_face(
        "Bonecrusher Giant",
        &["Giant"],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        },
        BONECRUSHER_GIANT_FRONT,
        (4, 3),
    );
    let stomp_face = build_adventure_spell_face(
        "Stomp",
        CoreType::Instant,
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        },
        STOMP,
    );

    // Subcase A: Choose front face (Bonecrusher Giant, MV 3).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let bonecrusher = sc
            .add_creature_to_graveyard(P0, "Bonecrusher Giant", 4, 3)
            .id();
        let mut runner = sc.build();
        attach_adventure_card(&mut runner, bonecrusher, &giant_face, &stomp_face);

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bonecrusher)),
            })
            .expect("target Bonecrusher Giant");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![bonecrusher],
            })
            .expect("select Bonecrusher Giant");

        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ModalFaceChoice { .. }
            ),
            "both faces of Bonecrusher Giant // Stomp fit <= 6 and must open ModalFaceChoice"
        );
        let actions = legal_actions(runner.state());
        assert!(actions.contains(&GameAction::ChooseModalFace { back_face: false }));
        assert!(actions.contains(&GameAction::ChooseModalFace { back_face: true }));

        runner
            .act(GameAction::ChooseModalFace { back_face: false })
            .expect("choose Bonecrusher Giant front face");
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(
            runner
                .state()
                .battlefield
                .iter()
                .any(
                    |&id| runner.state().objects[&id].name == "Bonecrusher Giant"
                        && runner.state().objects[&id].is_token
                ),
            "Bonecrusher Giant copy must enter battlefield as a token"
        );
    }

    // Subcase B: Choose back face (Stomp, MV 2) + Hedron Archive (MV 4) = 6 <= 6.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let bonecrusher = sc
            .add_creature_to_graveyard(P0, "Bonecrusher Giant", 4, 3)
            .id();
        let hedron = sc
            .add_artifact_to_graveyard(P0, "Hedron Archive")
            .with_mana_cost(ManaCost::generic(4))
            .from_oracle_text(HEDRON_ARCHIVE)
            .id();
        let mut runner = sc.build();
        attach_adventure_card(&mut runner, bonecrusher, &giant_face, &stomp_face);
        let p1_life_before = runner.state().players[1].life;

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        for card in [bonecrusher, hedron] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(card)),
                })
                .expect("target graveyard card");
        }
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![bonecrusher, hedron],
            })
            .expect("select [bonecrusher, hedron] (2 + 4 = 6 <= 6)");

        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ));
        runner
            .act(GameAction::ChooseModalFace { back_face: true })
            .expect("choose Stomp (MV 2)");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("target P1 with Stomp");
        advance_to_prompt_or_empty_stack(&mut runner);

        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(
            runner.state().players[1].life,
            p1_life_before - 2,
            "Stomp must deal 2 damage to P1"
        );
        assert!(
            runner
                .state()
                .battlefield
                .iter()
                .any(|&id| runner.state().objects[&id].name == "Hedron Archive"
                    && runner.state().objects[&id].is_token),
            "Stomp deducted 2 (leaving 4), so Hedron Archive (MV 4) must also cast as a token"
        );
        assert!(
            !runner.state().objects.values().any(|obj| obj.is_copy),
            "Stomp Adventure copy must cease to exist after resolving to exile"
        );
    }

    // Subcase C: Hostile cancel after choosing Stomp during TargetSelection.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let bonecrusher = sc
            .add_creature_to_graveyard(P0, "Bonecrusher Giant", 4, 3)
            .id();
        let mut runner = sc.build();
        attach_adventure_card(&mut runner, bonecrusher, &giant_face, &stomp_face);

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bonecrusher)),
            })
            .expect("target Bonecrusher Giant");
        advance_to_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![bonecrusher],
            })
            .expect("select Bonecrusher Giant");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ));
        runner
            .act(GameAction::ChooseModalFace { back_face: true })
            .expect("elect Stomp");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        runner
            .act(GameAction::CancelCast)
            .expect("cancel Stomp cast cleanly");
        advance_to_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(
            !runner.state().objects.values().any(|obj| obj.is_copy),
            "cancelled Adventure copy must cease with zero leaked objects"
        );
    }
}

/// Row F3-1 integration (CR 205.2a + CR 712.8 + CR 608.2d):
/// Exact 8-card high-MV Uldaros board covering all 8 nonland card types
/// (`Colossus of Akros`, `Invasion of Fiora // Marchesa, Resolute Monarch`,
/// `Ghalta, Primal Hunger`, `One with the Multiverse`, `Magma Opus`,
/// `All Is Dust`, `Ugin, the Spirit Dragon`, `Enter the Infinite`).
/// All 8 are legally targetable, and at `ChooseFromZoneChoice`, both
/// `legal_actions` and `candidate_actions` offer ONLY `[]` and `[Invasion of Fiora]`.
#[test]
fn uldaros_theorix_eight_card_high_mv_board_legal_actions() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    let uldaros = add_uldaros_to_hand(&mut sc, P0);

    let colossus = sc
        .add_creature_to_graveyard(P0, "Colossus of Akros", 10, 10)
        .as_artifact_creature()
        .with_subtypes(vec!["Golem"])
        .with_mana_cost(ManaCost::generic(8))
        .from_oracle_text(COLOSSUS_OF_AKROS)
        .id();
    let invasion_of_fiora = sc
        .add_artifact_to_graveyard(P0, "Invasion of Fiora")
        .with_subtypes(vec!["Siege"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 4,
        })
        .from_oracle_text(INVASION_OF_FIORA)
        .id();
    let ghalta = sc
        .add_creature_to_graveyard(P0, "Ghalta, Primal Hunger", 12, 12)
        .as_legendary()
        .with_subtypes(vec!["Elder", "Dinosaur"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
            generic: 10,
        })
        .from_oracle_text(GHALTA_PRIMAL_HUNGER)
        .id();
    let one_with_multiverse = sc
        .add_artifact_to_graveyard(P0, "One with the Multiverse")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 6,
        })
        .from_oracle_text(ONE_WITH_THE_MULTIVERSE)
        .id();
    let magma_opus = sc
        .add_spell_to_graveyard(P0, "Magma Opus", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
            generic: 6,
        })
        .from_oracle_text(MAGMA_OPUS)
        .id();
    let all_is_dust = sc
        .add_spell_to_graveyard(P0, "All Is Dust", false)
        .with_subtypes(vec!["Eldrazi"])
        .with_mana_cost(ManaCost::generic(7))
        .from_oracle_text(ALL_IS_DUST)
        .id();
    let ugin = sc
        .add_artifact_to_graveyard(P0, "Ugin, the Spirit Dragon")
        .as_legendary()
        .with_subtypes(vec!["Ugin"])
        .with_mana_cost(ManaCost::generic(8))
        .from_oracle_text(UGIN_THE_SPIRIT_DRAGON)
        .id();
    let enter_the_infinite = sc
        .add_spell_to_graveyard(P0, "Enter the Infinite", false)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                ManaCostShard::Blue,
                ManaCostShard::Blue,
                ManaCostShard::Blue,
                ManaCostShard::Blue,
            ],
            generic: 8,
        })
        .from_oracle_text(ENTER_THE_INFINITE)
        .id();

    let mut runner = sc.build();
    // Stamp exact printed core types & transform back face for Battle / Kindred / Planeswalker.
    {
        let fiora_obj = runner
            .state_mut()
            .objects
            .get_mut(&invasion_of_fiora)
            .unwrap();
        fiora_obj.card_types.core_types = vec![CoreType::Battle];
        fiora_obj.base_card_types.core_types = vec![CoreType::Battle];
        fiora_obj.back_face = Some(BackFaceData {
            name: "Marchesa, Resolute Monarch".to_string(),
            card_types: CardType {
                supertypes: vec![engine::types::card_type::Supertype::Legendary],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Human".to_string(), "Noble".to_string()],
            },
            layout_kind: Some(LayoutKind::Transform),
            ..Default::default()
        });
        let dust_obj = runner.state_mut().objects.get_mut(&all_is_dust).unwrap();
        dust_obj.card_types.core_types = vec![CoreType::Kindred, CoreType::Sorcery];
        dust_obj.base_card_types.core_types = vec![CoreType::Kindred, CoreType::Sorcery];
        let multiverse_obj = runner
            .state_mut()
            .objects
            .get_mut(&one_with_multiverse)
            .unwrap();
        multiverse_obj.card_types.core_types = vec![CoreType::Enchantment];
        multiverse_obj.base_card_types.core_types = vec![CoreType::Enchantment];
        let ugin_obj = runner.state_mut().objects.get_mut(&ugin).unwrap();
        ugin_obj.card_types.core_types = vec![CoreType::Planeswalker];
        ugin_obj.base_card_types.core_types = vec![CoreType::Planeswalker];
    }

    let eight_cards = [
        colossus,
        invasion_of_fiora,
        ghalta,
        one_with_multiverse,
        magma_opus,
        all_is_dust,
        ugin,
        enter_the_infinite,
    ];

    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);
    for card in eight_cards {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ),
            "must remain in TriggerTargetSelection for all 8 distinct nonland types"
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(card)),
            })
            .expect("all 8 distinct nonland card types must be targetable");
    }
    advance_to_prompt_or_empty_stack(&mut runner);

    let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected ChooseFromZoneChoice for 8 exiled cards, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 8);

    let legal = legal_actions(runner.state());
    let expected = vec![
        GameAction::SelectCards { cards: vec![] },
        GameAction::SelectCards {
            cards: vec![invasion_of_fiora],
        },
    ];
    assert_eq!(legal, expected);

    let cand_actions: Vec<GameAction> = candidate_actions(runner.state())
        .into_iter()
        .map(|c| c.action)
        .collect();
    assert_eq!(cand_actions, expected);
}

/// CR 709.4c + CR 716.4: `CharacteristicView::core_types` exposes both halves
/// of an off-stack split card (`Commit // Memory`, Instant // Sorcery) to
/// `TargetSelectionConstraint::DistinctCardTypes`, while an Adventure card
/// (`Bonecrusher Giant // Stomp`, Creature main / Instant Adventure) keeps only
/// its normal creature characteristics in the graveyard.
#[test]
fn uldaros_theorix_split_card_covers_second_half_while_adventure_uses_main_face_only() {
    const COMMIT: &str =
        "Put target spell or nonland permanent into its owner's library second from the top.";
    const MEMORY: &str = "Aftermath (Cast this spell only from your graveyard. Then exile it.)\nEach player shuffles their hand and graveyard into their library, then draws seven cards.";
    const BONECRUSHER_GIANT: &str = "Whenever this creature becomes the target of a spell, this creature deals 2 damage to that spell's controller.";
    const STOMP: &str = "Damage can't be prevented this turn. Stomp deals 2 damage to any target.";

    // Part A (CR 709.4c positive): Commit // Memory (Instant // Sorcery) in P0's
    // graveyard pairs with Lightning Bolt (Instant) so both are targetable and exiled.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let bolt = sc
            .add_spell_to_graveyard(P0, "Lightning Bolt", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            })
            .from_oracle_text(LIGHTNING_BOLT)
            .id();
        let commit_memory = sc.add_spell_to_graveyard(P0, "Commit", true).id();
        let mut runner = sc.build();

        let commit_face = build_split_face(
            "Commit",
            CoreType::Instant,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 3,
            },
            COMMIT,
        );
        let memory_face = build_split_face(
            "Memory",
            CoreType::Sorcery,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                generic: 4,
            },
            MEMORY,
        );
        attach_split_card(
            &mut runner,
            commit_memory,
            &commit_face,
            &memory_face,
            false,
        );

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);

        // Slot 0: pick Lightning Bolt (Instant).
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bolt)),
            })
            .expect("pick Lightning Bolt");

        // Slot 1: Commit // Memory MUST remain legal via its Sorcery half (CR 709.4c).
        let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for
        else {
            panic!(
                "expected TriggerTargetSelection for slot 1, got {:?}",
                runner.state().waiting_for
            );
        };
        assert!(
            selection
                .current_legal_targets
                .contains(&TargetRef::Object(commit_memory)),
            "Commit // Memory (Instant // Sorcery) must remain targetable alongside Lightning Bolt (CR 709.4c)"
        );

        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(commit_memory)),
            })
            .expect("pick Commit // Memory as Sorcery");
        advance_to_prompt_or_empty_stack(&mut runner);

        assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
        assert_eq!(runner.state().objects[&commit_memory].zone, Zone::Exile);
    }

    // Part B (CR 716.4 negative control + reach-guard): Bonecrusher Giant // Stomp
    // (Creature main / Instant Adventure) has ONLY Creature in the graveyard.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let bonecrusher = sc
            .add_creature_to_graveyard(P0, "Bonecrusher Giant", 4, 3)
            .with_subtypes(vec!["Giant"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            })
            .from_oracle_text(BONECRUSHER_GIANT)
            .id();
        let bear = sc
            .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            })
            .id();
        let bolt = sc
            .add_spell_to_graveyard(P0, "Lightning Bolt", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            })
            .from_oracle_text(LIGHTNING_BOLT)
            .id();
        let mut runner = sc.build();

        let stomp_parsed = parse_oracle_text(
            STOMP,
            "Stomp",
            &[],
            &["Instant".to_string()],
            &["Adventure".to_string()],
        );
        let stomp_face = CardFace {
            name: "Stomp".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            },
            card_type: CardType {
                core_types: vec![CoreType::Instant],
                subtypes: vec!["Adventure".to_string()],
                ..Default::default()
            },
            oracle_text: Some(STOMP.to_string()),
            keywords: stomp_parsed.extracted_keywords,
            abilities: stomp_parsed.abilities,
            triggers: stomp_parsed.triggers,
            static_abilities: stomp_parsed.statics,
            replacements: stomp_parsed.replacements,
            additional_cost: stomp_parsed.additional_cost,
            ..Default::default()
        };
        {
            let obj = runner
                .state_mut()
                .objects
                .get_mut(&bonecrusher)
                .expect("Bonecrusher Giant exists");
            let mut back_data = BackFaceData::default();
            apply_card_face_to_back_face(&mut back_data, &stomp_face);
            back_data.layout_kind = Some(LayoutKind::Adventure);
            obj.back_face = Some(back_data);
        }

        cast_from_hand(&mut runner, uldaros);
        advance_to_prompt_or_empty_stack(&mut runner);

        // Positive reach-guard: before Slot 0 picks Bonecrusher Giant, all three
        // graveyard cards (including Grizzly Bears) are individually legal targets.
        let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for
        else {
            panic!(
                "expected TriggerTargetSelection for slot 0, got {:?}",
                runner.state().waiting_for
            );
        };
        for id in [bear, bonecrusher, bolt] {
            assert!(
                selection
                    .current_legal_targets
                    .contains(&TargetRef::Object(id)),
                "reach-guard: slot 0 must offer {id:?} as an individually legal target"
            );
        }

        // Slot 0: pick Bonecrusher Giant // Stomp (Creature only in graveyard, CR 716.4).
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bonecrusher)),
            })
            .expect("pick Bonecrusher Giant");

        // Slot 1: Grizzly Bears (Creature) MUST be pruned and rejected, while paired
        // positive reach-guard confirms Lightning Bolt (Instant) IS legal.
        let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for
        else {
            panic!(
                "expected TriggerTargetSelection for slot 1, got {:?}",
                runner.state().waiting_for
            );
        };
        assert!(
            !selection
                .current_legal_targets
                .contains(&TargetRef::Object(bear)),
            "Adventure Instant half must NOT make Grizzly Bears legal alongside Bonecrusher Giant (CR 716.4)"
        );
        assert!(
            selection
                .current_legal_targets
                .contains(&TargetRef::Object(bolt)),
            "reach-guard: Lightning Bolt (Instant) must remain legal alongside Bonecrusher Giant"
        );
        let err = runner.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        });
        assert!(
            matches!(
                err,
                Err(EngineError::InvalidAction(ref msg)) if msg == "Illegal target selected"
            ),
            "selecting Grizzly Bears alongside Bonecrusher Giant must be rejected by DistinctCardTypes pruning (CR 716.4); got {err:?}"
        );

        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bolt)),
            })
            .expect("pick Lightning Bolt");
        advance_to_prompt_or_empty_stack(&mut runner);

        assert_eq!(runner.state().objects[&bonecrusher].zone, Zone::Exile);
        assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
        assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
    }
}

/// CR 608.2b + CR 608.2h + CR 709.4c: When Uldaros Theorix announces
/// `Commit // Memory` (Instant // Sorcery) and `Lightning Bolt` (Instant), and
/// `Cling to Dust` exiles `Commit // Memory` before Uldaros's trigger resolves,
/// exit LKI preserves both `Instant` and `Sorcery` for `Commit // Memory`.
/// Uldaros's trigger therefore still exiles `Lightning Bolt` and offers its copy.
#[test]
fn uldaros_theorix_split_card_partial_graveyard_departure_still_exiles_bolt() {
    const COMMIT: &str =
        "Put target spell or nonland permanent into its owner's library second from the top.";
    const MEMORY: &str = "Aftermath (Cast this spell only from your graveyard. Then exile it.)\nEach player shuffles their hand and graveyard into their library, then draws seven cards.";

    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, uldaros_mana_pool());
    sc.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])],
    );
    let uldaros = add_uldaros_to_hand(&mut sc, P0);
    let commit_memory = sc.add_spell_to_graveyard(P0, "Commit", true).id();
    let bolt = sc
        .add_spell_to_graveyard(P0, "Lightning Bolt", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .from_oracle_text(LIGHTNING_BOLT)
        .id();
    let cling = sc
        .add_spell_to_hand_from_oracle(P1, "Cling to Dust", true, CLING_TO_DUST)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .id();
    sc.add_card_to_library_top(P1, "Swamp");
    let mut runner = sc.build();

    let commit_face = build_split_face(
        "Commit",
        CoreType::Instant,
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        },
        COMMIT,
    );
    let memory_face = build_split_face(
        "Memory",
        CoreType::Sorcery,
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 4,
        },
        MEMORY,
    );
    attach_split_card(
        &mut runner,
        commit_memory,
        &commit_face,
        &memory_face,
        false,
    );

    // Verify all three LKI/zone-change/event-object snapshot siblings preserve
    // both split halves' card types off the stack (CR 709.4c).
    let commit_obj = &runner.state().objects[&commit_memory];
    let public_types = commit_obj.snapshot_public_characteristics().card_types;
    assert!(
        public_types.contains(&CoreType::Instant) && public_types.contains(&CoreType::Sorcery),
        "snapshot_public_characteristics must preserve both split halves; got {public_types:?}"
    );
    let zone_change_types = commit_obj
        .snapshot_for_zone_change(commit_memory, Some(Zone::Graveyard), Zone::Exile)
        .core_types;
    assert!(
        zone_change_types.contains(&CoreType::Instant)
            && zone_change_types.contains(&CoreType::Sorcery),
        "snapshot_for_zone_change must preserve both split halves; got {zone_change_types:?}"
    );
    let event_types = runner
        .state()
        .capture_event_object_snapshot(commit_memory)
        .expect("event-object snapshot must exist for Commit // Memory")
        .core_types;
    assert!(
        event_types.contains(&CoreType::Instant) && event_types.contains(&CoreType::Sorcery),
        "capture_event_object_snapshot must preserve both split halves; got {event_types:?}"
    );

    // Announce Uldaros Theorix targeting Commit // Memory + Lightning Bolt.
    cast_from_hand(&mut runner, uldaros);
    advance_to_prompt_or_empty_stack(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "expected TriggerTargetSelection, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(commit_memory)),
        })
        .expect("target Commit // Memory");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bolt)),
        })
        .expect("target Lightning Bolt");

    // P0 passes priority; P1 casts Cling to Dust targeting Commit // Memory.
    let p1_lib_before = runner.state().players[1].library.len();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    let cling_card = runner.state().objects[&cling].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: cling,
            card_id: cling_card,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 casts Cling to Dust");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "casting Cling to Dust must open TargetSelection, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(commit_memory)),
        })
        .expect("P1 targets Commit // Memory with Cling to Dust");

    // Resolve Cling to Dust and then Uldaros's ETB trigger.
    advance_to_prompt_or_empty_stack(&mut runner);

    assert_eq!(
        runner.state().objects[&commit_memory].zone,
        Zone::Exile,
        "reach-guard: Cling to Dust must exile Commit // Memory"
    );
    assert_eq!(
        runner.state().players[1].library.len(),
        p1_lib_before - 1,
        "reach-guard: Cling to Dust non-creature branch must draw a card for P1"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "CR 608.2b + CR 608.2h + CR 709.4c: exit LKI for Commit // Memory keeps [Instant, Sorcery], so Lightning Bolt must still be exiled"
    );
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P0);
            assert_eq!(
                cards,
                &vec![bolt],
                "Uldaros Theorix must still offer Lightning Bolt's copy after Commit // Memory leaves the graveyard"
            );
        }
        other => {
            panic!("expected ChooseFromZoneChoice offering Lightning Bolt's copy, got {other:?}")
        }
    }
}
