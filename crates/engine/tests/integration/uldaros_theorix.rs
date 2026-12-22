//! Integration tests for **Uldaros Theorix** (`FRA #159`) and its general card classes:
//! - Class A: Gendered cast-provenance intervening-if (`if you cast him/her`) — CR 603.4 + CR 601.2
//! - Class B: `TargetSelectionConstraint::DistinctCardTypes` (`of each card type`) — CR 115.1 + CR 205.2a + CR 300.1 + CR 308 + CR 601.2c + CR 608.2b/h
//! - Class C: `Effect::CastCopyOfCard` whole-set `TotalManaValue` constraint, permanent-spell copy → token, Aura copy announcement, and `{X}` → X=0 — CR 707.12 + CR 707.12a + CR 707.10f + CR 608.3c/f + CR 303.4a + CR 107.3b + CR 202.3e

use engine::ai_support::{candidate_actions, legal_actions};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ChooseFromZoneConstraint, Comparator, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{
    CastPaymentMode, CopyChoiceMode, TargetSelectionConstraint, WaitingFor,
};
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::object_data::AttachTarget;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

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
const OPT: &str = "Scry 1.\nDraw a card.";
const DIVINATION: &str = "Draw two cards.";
const SOL_RING: &str = "{T}: Add {C}{C}.";
const CLING_TO_DUST: &str = "Exile target card from a graveyard. If it was a creature card, you gain 3 life. Otherwise, you draw a card.\nEscape—{3}{B}, Exile five other cards from your graveyard.";
const ZOMBIFY: &str = "Return target creature card from your graveyard to the battlefield.";
const AETHERSNATCH: &str = "Gain control of target spell. You may choose new targets for it. (If that spell becomes a permanent, it enters under your control.)";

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
        .add_spell_to_exile(P0, "Unrelated Exiled Card", true)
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
    // Part A: With a creature on the battlefield, Pacifism copy opens
    // CopyRetarget { mode: Some(Announce) } and attaches as a token Aura.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let host = sc.add_creature(P1, "Hill Giant", 3, 3).id();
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

        // Must pause in CopyRetarget(Announce) offering the battlefield creatures (including Hill Giant).
        match &runner.state().waiting_for {
            WaitingFor::CopyRetarget {
                mode, target_slots, ..
            } => {
                assert_eq!(*mode, Some(CopyChoiceMode::Announce));
                assert_eq!(target_slots.len(), 1);
                assert!(target_slots[0]
                    .legal_alternatives
                    .contains(&TargetRef::Object(host)));
            }
            other => panic!("expected CopyRetarget(Announce) for Pacifism copy, got {other:?}"),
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
    // ("Enchant land" with zero lands on battlefield) is filtered out by
    // `copy_castable_from_original_zone` so it never crashes.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, uldaros_mana_pool());
        let uldaros = add_uldaros_to_hand(&mut sc, P0);
        let land_aura = sc
            .add_spell_to_graveyard(P0, "Wild Growth", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(
                &["Enchant"],
                "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.",
            )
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

        assert!(runner.state().stack.is_empty());
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "untargetable Aura copy must be filtered out cleanly, got {:?}",
            runner.state().waiting_for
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

    // Blaze opens CopyRetarget(Announce) for its "any target" slot with cost_x_paid == Some(0).
    let copy_id = match &runner.state().waiting_for {
        WaitingFor::CopyRetarget { copy_id, mode, .. } => {
            assert_eq!(*mode, Some(CopyChoiceMode::Announce));
            *copy_id
        }
        other => panic!("expected CopyRetarget(Announce) for Blaze copy, got {other:?}"),
    };
    assert_eq!(
        runner.state().objects[&copy_id].cost_x_paid,
        Some(0),
        "CR 107.3b: Blaze copy cast without paying mana cost must stamp cost_x_paid = Some(0)"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target P1 with Blaze copy");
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
