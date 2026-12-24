//! CR 701.23a + CR 701.20b + CR 706.3a + CR 706.3b + CR 608.2c:
//! End-to-end production-resolution tests for:
//! 1. Compound search-and-put-into-hand clauses on ordinary and flashback-override
//!    branches (`Increasing Ambition`).
//! 2. Destination-less library search publishing a tracked set consumed by a
//!    following die-result table (`Druid of the Emerald Grove` rows `9 or less`
//!    and `20+`, plus multi-authority hostile fail-to-find).

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::game_state_kinds::CastingVariant;
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const INCREASING_AMBITION: &str = "Search your library for a card and put that card into your hand. If this spell was cast from a graveyard, instead search your library for two cards and put those cards into your hand. Then shuffle.\nFlashback {7}{B} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

const DRUID_OF_THE_EMERALD_GROVE: &str = "When this creature enters, search your library for up to two basic land cards and reveal them, then roll a d20.\n9 or less | Put those cards into your hand, then shuffle.\n10\u{2014}19 | Put one of those cards onto the battlefield tapped and the other into your hand, then shuffle.\n20+ | Put those cards onto the battlefield tapped, then shuffle.";

fn fund_mana(scenario: &mut GameScenario, colorless: usize, color: ManaType, colored: usize) {
    let mut units = Vec::with_capacity(colorless + colored);
    for _ in 0..colorless {
        units.push(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(9000),
            false,
            vec![],
        ));
    }
    for _ in 0..colored {
        units.push(ManaUnit::new(color, ObjectId(9001), false, vec![]));
    }
    scenario.with_mana_pool(P0, units);
}

fn mark_basic_lands(runner: &mut GameRunner, ids: &[ObjectId]) {
    for &id in ids {
        let obj = runner.state_mut().objects.get_mut(&id).unwrap();
        if !obj.card_types.supertypes.contains(&Supertype::Basic) {
            obj.card_types.supertypes.push(Supertype::Basic);
        }
        obj.base_card_types = obj.card_types.clone();
    }
}

fn pass_both(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..2 {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    events
}

fn assert_complete(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected completion at WaitingFor::Priority, got {:?}",
        state.waiting_for
    );
    assert!(
        state.stack.is_empty(),
        "stack must be empty after resolution"
    );
    assert!(
        state.resolution_stack.is_empty(),
        "resolution_stack must be empty after resolution"
    );
}

/// CR 701.23a + CR 702.34a + CR 608.2c: Increasing Ambition delivers 1 chosen
/// card on ordinary cast from hand (and goes to graveyard) and delivers BOTH
/// chosen cards to hand before shuffling on Flashback cast from graveyard (and
/// exiles itself), leaving unchosen library cards and exiled decoys untouched.
#[test]
fn increasing_ambition_ordinary_and_flashback_resolution() {
    // Part 1: Ordinary cast from hand ({4}{B}) -> searches for 1 card -> Hand,
    // spell goes to Graveyard.
    {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let spell = s
            .add_spell_to_hand(P0, "Increasing Ambition", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 4,
            })
            .from_oracle_text_with_keywords(&["Flashback"], INCREASING_AMBITION)
            .id();
        let pick1 = s.add_card_to_library_top(P0, "Target Pick 1");
        let unchosen = s.add_card_to_library_top(P0, "Unchosen Library Card");
        fund_mana(&mut s, 4, ManaType::Black, 1);

        let mut runner = s.build();
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        pass_both(&mut runner);

        let WaitingFor::SearchChoice { cards, count, .. } = &runner.state().waiting_for else {
            panic!(
                "expected SearchChoice on ordinary cast, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(
            *count, 1,
            "ordinary Increasing Ambition searches for 1 card"
        );
        assert!(cards.contains(&pick1) && cards.contains(&unchosen));

        let events = runner
            .act(GameAction::SelectCards { cards: vec![pick1] })
            .unwrap()
            .events;
        assert_complete(&runner);
        assert_eq!(runner.state().objects[&pick1].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&unchosen].zone, Zone::Library);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert!(
            events.iter().any(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Library),
                        to: Zone::Hand,
                        ..
                    } if *object_id == pick1
                )
            }),
            "chosen card must move Library -> Hand"
        );
    }

    // Part 2: Flashback cast from graveyard ({7}{B}) -> searches for 2 cards ->
    // BOTH reach Hand before Shuffle, unchosen card stays in Library, exiled
    // decoy stays in Exile, spell is exiled by Flashback.
    {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let spell = s
            .add_spell_to_graveyard(P0, "Increasing Ambition", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 4,
            })
            .from_oracle_text_with_keywords(&["Flashback"], INCREASING_AMBITION)
            .id();
        let pick1 = s.add_card_to_library_top(P0, "Flashback Pick 1");
        let pick2 = s.add_card_to_library_top(P0, "Flashback Pick 2");
        let unchosen = s.add_card_to_library_top(P0, "Unchosen Library Card");
        let exiled_decoy = s.add_creature_to_exile(P0, "Exiled Decoy", 2, 2).id();
        fund_mana(&mut s, 7, ManaType::Black, 1);

        let mut runner = s.build();
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .resolve();

        let WaitingFor::SearchChoice { cards, count, .. } = &runner.state().waiting_for else {
            panic!(
                "expected SearchChoice on Flashback cast, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(
            *count, 2,
            "flashback Increasing Ambition must search for 2 cards"
        );
        assert!(cards.contains(&pick1) && cards.contains(&pick2) && cards.contains(&unchosen));

        let events = runner
            .act(GameAction::SelectCards {
                cards: vec![pick1, pick2],
            })
            .unwrap()
            .events;
        assert_complete(&runner);

        assert_eq!(runner.state().objects[&pick1].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&pick2].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&unchosen].zone, Zone::Library);
        assert_eq!(runner.state().objects[&exiled_decoy].zone, Zone::Exile);
        assert_eq!(
            runner.state().objects[&spell].zone,
            Zone::Exile,
            "Flashback must exile Increasing Ambition upon resolution"
        );

        let move1_idx = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Library),
                        to: Zone::Hand,
                        ..
                    } if *object_id == pick1
                )
            })
            .expect("pick1 must move Library -> Hand");
        let move2_idx = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Library),
                        to: Zone::Hand,
                        ..
                    } if *object_id == pick2
                )
            })
            .expect("pick2 must move Library -> Hand");
        let shuffle_idx = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Shuffle,
                        ..
                    }
                )
            })
            .expect("flashback Increasing Ambition must shuffle");
        assert!(
            move1_idx < shuffle_idx && move2_idx < shuffle_idx,
            "both chosen cards must move to hand before Shuffle ({move1_idx}, {move2_idx}, {shuffle_idx})"
        );
    }
}

struct DruidRun {
    runner: GameRunner,
    events: Vec<GameEvent>,
    roll: u8,
    land1: ObjectId,
    land2: ObjectId,
    unchosen_land: ObjectId,
    exiled_land: ObjectId,
}

fn run_druid_etb(seed: u64, pick_both: bool, seed_prior_tracked_set: bool) -> DruidRun {
    let mut s = GameScenario::new_n_player(2, seed);
    s.at_phase(Phase::PreCombatMain);
    let druid = s
        .add_creature_to_hand(P0, "Druid of the Emerald Grove", 2, 2)
        .with_subtypes(vec!["Dwarf", "Druid"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 3,
        })
        .from_oracle_text(DRUID_OF_THE_EMERALD_GROVE)
        .id();
    let land1 = s
        .add_land_to_library_top(P0, "Forest")
        .with_subtypes(vec!["Forest"])
        .id();
    let land2 = s
        .add_land_to_library_top(P0, "Plains")
        .with_subtypes(vec!["Plains"])
        .id();
    let unchosen_land = s
        .add_land_to_library_top(P0, "Island")
        .with_subtypes(vec!["Island"])
        .id();
    let exiled_land = s
        .add_land_to_exile(P0, "Mountain")
        .with_subtypes(vec!["Mountain"])
        .id();
    fund_mana(&mut s, 3, ManaType::Green, 1);

    let mut runner = s.build();
    mark_basic_lands(&mut runner, &[land1, land2, unchosen_land, exiled_land]);

    // Cast Druid from hand and resolve creature onto battlefield -> ETB trigger stacks.
    let druid_card_id = runner.state().objects[&druid].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: druid,
            card_id: druid_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    pass_both(&mut runner);
    assert_eq!(runner.state().objects[&druid].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Druid's ETB trigger must be on the stack"
    );

    if seed_prior_tracked_set {
        let state = runner.state_mut();
        let prior_set = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state
            .tracked_object_sets
            .insert(prior_set, vec![unchosen_land]);
        state.chain_tracked_set_id = Some(prior_set);
    }

    // Resolve ETB trigger -> pauses at SearchChoice.
    pass_both(&mut runner);
    let WaitingFor::SearchChoice { cards, count, .. } = &runner.state().waiting_for else {
        panic!(
            "expected SearchChoice from Druid ETB, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*count, 2);
    assert!(cards.contains(&land1) && cards.contains(&land2) && cards.contains(&unchosen_land));
    assert!(
        !cards.contains(&exiled_land),
        "exiled basic land must not appear in library search"
    );

    let chosen = if pick_both {
        vec![land1, land2]
    } else {
        vec![]
    };
    let events = runner
        .act(GameAction::SelectCards { cards: chosen })
        .unwrap()
        .events;
    let roll = events
        .iter()
        .find_map(|e| match e {
            GameEvent::DieRolled {
                sides: 20,
                result: Some(r),
                ..
            } => Some(*r),
            _ => None,
        })
        .expect("Druid ETB must roll a d20 after SearchChoice");
    DruidRun {
        runner,
        events,
        roll,
        land1,
        land2,
        unchosen_land,
        exiled_land,
    }
}

fn find_druid_seed(predicate: impl Fn(u8) -> bool, pick_both: bool, seed_prior: bool) -> DruidRun {
    for seed in 1..=2000 {
        let run = run_druid_etb(seed, pick_both, seed_prior);
        if predicate(run.roll) {
            return run;
        }
    }
    panic!("failed to find a deterministic d20 seed matching predicate within 2000 seeds");
}

/// CR 701.23a + CR 701.20b + CR 706.3a + CR 706.3b + CR 608.2c:
/// Druid of the Emerald Grove's ETB trigger searches for up to 2 basic lands
/// without moving them prematurely, rolls a d20, and:
/// - on `9 or less`: delivers BOTH searched lands from Library to Hand BEFORE
///   Shuffle, leaving unchosen library lands and exiled basic lands untouched;
/// - on `20+`: delivers BOTH searched lands from Library to Battlefield tapped
///   BEFORE Shuffle;
/// - on multi-authority hostile fail-to-find (`cards: vec![]` with a prior
///   non-empty tracked set referencing a library basic land): moves 0 cards to
///   Hand and leaves the prior tracked set's basic land in Library.
#[test]
fn druid_of_the_emerald_grove_roll_9_or_less_delivers_both_lands_before_shuffle() {
    // 1. Row "9 or less": both chosen lands move Library -> Hand before Shuffle.
    {
        let run = find_druid_seed(|r| r <= 9, true, false);
        assert!(run.roll <= 9);
        assert_complete(&run.runner);
        assert_eq!(run.runner.state().objects[&run.land1].zone, Zone::Hand);
        assert_eq!(run.runner.state().objects[&run.land2].zone, Zone::Hand);
        assert_eq!(
            run.runner.state().objects[&run.unchosen_land].zone,
            Zone::Library
        );
        assert_eq!(
            run.runner.state().objects[&run.exiled_land].zone,
            Zone::Exile,
            "hostile exiled basic land must remain in Exile"
        );

        let move1_idx = run
            .events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Library),
                        to: Zone::Hand,
                        ..
                    } if *object_id == run.land1
                )
            })
            .expect("land1 must move Library -> Hand");
        let move2_idx = run
            .events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Library),
                        to: Zone::Hand,
                        ..
                    } if *object_id == run.land2
                )
            })
            .expect("land2 must move Library -> Hand");
        let shuffle_idx = run
            .events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Shuffle,
                        ..
                    }
                )
            })
            .expect("Druid row 9 or less must shuffle");
        assert!(
            move1_idx < shuffle_idx && move2_idx < shuffle_idx,
            "both searched lands must reach Hand before Shuffle ({move1_idx}, {move2_idx}, {shuffle_idx})"
        );
    }

    // 2. Row "20+": both chosen lands enter Battlefield tapped before Shuffle.
    {
        let run = find_druid_seed(|r| r >= 20, true, false);
        assert!(run.roll >= 20);
        assert_complete(&run.runner);
        for land in [run.land1, run.land2] {
            let obj = &run.runner.state().objects[&land];
            assert_eq!(obj.zone, Zone::Battlefield);
            assert!(
                obj.tapped,
                "20+ row must put searched lands onto the battlefield tapped"
            );
        }
        assert_eq!(
            run.runner.state().objects[&run.unchosen_land].zone,
            Zone::Library
        );
        assert_eq!(
            run.runner.state().objects[&run.exiled_land].zone,
            Zone::Exile
        );

        let move1_idx = run
            .events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Library),
                        to: Zone::Battlefield,
                        ..
                    } if *object_id == run.land1
                )
            })
            .expect("land1 must move Library -> Battlefield");
        let move2_idx = run
            .events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Library),
                        to: Zone::Battlefield,
                        ..
                    } if *object_id == run.land2
                )
            })
            .expect("land2 must move Library -> Battlefield");
        let shuffle_idx = run
            .events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Shuffle,
                        ..
                    }
                )
            })
            .expect("Druid row 20+ must shuffle");
        assert!(
            move1_idx < shuffle_idx && move2_idx < shuffle_idx,
            "both searched lands must reach Battlefield before Shuffle"
        );
    }

    // 3. Multi-authority hostile fail-to-find: a prior non-empty tracked set
    // referencing a basic land in controller's library must NOT leak when
    // Druid's search fails to find (`cards: vec![]`) and rolls 9 or less.
    {
        let run = find_druid_seed(|r| r <= 9, false, true);
        assert!(run.roll <= 9);
        assert_complete(&run.runner);
        assert!(
            run.runner.state().players[0].hand.is_empty(),
            "fail-to-find must deliver 0 cards to hand, got {:?}",
            run.runner.state().players[0].hand
        );
        assert_eq!(
            run.runner.state().objects[&run.unchosen_land].zone,
            Zone::Library,
            "prior tracked set's basic land in library must remain in Library"
        );
        assert_eq!(run.runner.state().objects[&run.land1].zone, Zone::Library);
        assert_eq!(run.runner.state().objects[&run.land2].zone, Zone::Library);
        assert!(
            run.events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::Shuffle,
                    ..
                }
            )),
            "shuffle must still execute on fail-to-find"
        );
    }
}
