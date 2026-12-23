use engine::game::object_reads::Reader;
use engine::{
    database::card_db::CardDatabase,
    game::{
        printed_cards::{
            rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
        },
        scenario::{GameRunner, GameScenario, P0, P1},
        scenario_db::GameScenarioDbExt,
    },
    types::{
        ability::TargetRef,
        actions::GameAction,
        counter::CounterType,
        game_state::{
            AutoMayChoice, CastPaymentMode, PersistedGameState, PersistedRestoreFinalization,
            WaitingFor,
        },
        identifiers::ObjectId,
        phase::Phase,
        player::PlayerId,
        zones::Zone,
    },
};
/// Regression for Bloodchief Ascension's optional loss and its conditional gain (#11666).
/// The fixture holds four server saves from main: two windows after Ascension
/// and Mindcrank eliminated a player and two live Thought Scour payment prompts.
use std::{
    io::Read,
    path::Path,
    sync::{Arc, OnceLock},
};

fn cards() -> Arc<CardDatabase> {
    static DB: OnceLock<Arc<CardDatabase>> = OnceLock::new();
    DB.get_or_init(|| {
        Arc::new(
            CardDatabase::from_mtgjson(
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/optional_loss_cards.json"),
            )
            .unwrap(),
        )
    })
    .clone()
}

fn restore(save: PersistedGameState) -> GameRunner {
    let db = cards();
    let state = save
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                &db,
                CardDbRehydrationFinalization::Defer,
            );
            engine::game::install_card_db(state, db);
            engine::game::combat::refresh_combat_declaration_waiting_for(state);
            Ok(())
        })
        .unwrap();
    GameRunner::from_state(state)
}

/// Decisions reached by the three public-action drivers in this regression.
enum Prompt<'a> {
    Priority(PlayerId),
    SelectTarget,
    OrderTriggers(usize),
    Optional(PlayerId),
    Attackers,
    Blockers,
    SelectCards(PlayerId, &'a [ObjectId]),
    Unexpected,
}

fn prompt(waiting: &WaitingFor) -> Prompt<'_> {
    use WaitingFor::*;
    match waiting {
        Priority { player } => Prompt::Priority(*player),
        TargetSelection { .. } | TriggerTargetSelection { .. } => Prompt::SelectTarget,
        OrderTriggers { triggers, .. } => Prompt::OrderTriggers(triggers.len()),
        OptionalEffectChoice { player, .. } => Prompt::Optional(*player),
        DeclareAttackers { .. } => Prompt::Attackers,
        DeclareBlockers { .. } => Prompt::Blockers,
        EffectZoneChoice { player, cards, .. } => Prompt::SelectCards(*player, cards),
        ResolveAllConsent { .. }
        | ResolveAllReady { .. }
        | MeldPairChoice { .. }
        | MeldAttackTargetChoice { .. }
        | EntryAttackTargetChoice { .. }
        | EntryBlockingAttackerChoice { .. }
        | MulliganDecision { .. }
        | OpeningHandBottomCards { .. }
        | ManaPayment { .. }
        | ManaSourceSelection { .. }
        | AssistChoosePlayer { .. }
        | AssistPayment { .. }
        | ChooseXValue { .. }
        | UntapChoice { .. }
        | ChooseUntapSubset { .. }
        | ExertChoice { .. }
        | EnlistChoice { .. }
        | GameOver { .. }
        | ReplacementChoice { .. }
        | ReplacementDecisionOrder { .. }
        | EntryControllerChoice { .. }
        | CopyTargetChoice { .. }
        | ExploreChoice { .. }
        | ReturnAsAuraTarget { .. }
        | ChooseTokenHost { .. }
        | EquipTarget { .. }
        | CrewVehicle { .. }
        | StationTarget { .. }
        | SaddleMount { .. }
        | LibraryTopArrangement { .. }
        | ScryChoice { .. }
        | RippleRevealChoice { .. }
        | RippleBottomOrder { .. }
        | RevealUntilBottomOrder { .. }
        | DigBottomOrder { .. }
        | ArrangePlanarDeckTopChoice { .. }
        | RedistributeLifeTotals { .. }
        | CoinFlipKeepChoice { .. }
        | DieKeepChoice { .. }
        | DigChoice { .. }
        | DigRestSplitChoice { .. }
        | SurveilChoice { .. }
        | RevealChoice { .. }
        | SearchChoice { .. }
        | SearchPartitionChoice { .. }
        | OutsideGameChoice { .. }
        | ChooseFromZoneChoice { .. }
        | BeholdChoice { .. }
        | EmpowerJaceChoice { .. }
        | MemberOrderChoice { .. }
        | ChooseOneOfBranch { .. }
        | ConniveDiscard { .. }
        | DiscardChoice { .. }
        | HeroEventChoice { .. }
        | DrawnThisTurnTopdeckChoice { .. }
        | LearnChoice { .. }
        | ManifestDreadChoice { .. }
        | BetweenGamesSideboard { .. }
        | BetweenGamesChoosePlayDraw { .. }
        | ChooseStartingPlayer { .. }
        | ChooseDrawStepOrder { .. }
        | NamedChoice { .. }
        | OpponentGuess { .. }
        | SpellbookDraft { .. }
        | DamageSourceChoice { .. }
        | ModeChoice { .. }
        | DiscardToHandSize { .. }
        | OptionalCostChoice { .. }
        | ChooseGiftRecipient { .. }
        | SpliceOffer { .. }
        | DefilerPayment { .. }
        | OrderCostReductions { .. }
        | CastOffer { .. }
        | ModalFaceChoice { .. }
        | AlternativeCastChoice { .. }
        | MutateMergeChoice { .. }
        | CipherEncodeChoice { .. }
        | CastingVariantChoice { .. }
        | ChoosePermanentTypeSlot { .. }
        | MultiTargetSelection { .. }
        | AbilityModeChoice { .. }
        | ResolutionOptionalPaymentChoice { .. }
        | PairChoice { .. }
        | TributeChoice { .. }
        | MiracleReveal { .. }
        | OpponentMayChoice { .. }
        | LoopShortcut { .. }
        | RespondToShortcut { .. }
        | PrecastCopyShortcutOffer { .. }
        | RespondToPrecastCopyShortcut { .. }
        | UnlessPayment { .. }
        | UnlessPaymentChooseCost { .. }
        | WardDiscardChoice { .. }
        | UnlessBlightChoice { .. }
        | WardSacrificeChoice { .. }
        | UnlessBounceChoice { .. }
        | ChooseRingBearer { .. }
        | ChooseRoomDoor { .. }
        | ChooseDungeon { .. }
        | ChooseDungeonRoom { .. }
        | SpecializeColor { .. }
        | PayCost { .. }
        | ActivationCostOneOfChoice { .. }
        | CostTypeChoice { .. }
        | BlightChoice { .. }
        | PayManaAbilityMana { .. }
        | ManaAbilityManaPayment { .. }
        | ChooseManaColor { .. }
        | CollectEvidenceChoice { .. }
        | HarmonizeTapChoice { .. }
        | RevealUntilKeptChoice { .. }
        | RepeatDecision { .. }
        | TopOrBottomChoice { .. }
        | PopulateChoice { .. }
        | ClashChooseOpponent { .. }
        | ChooseFromZoneOpponentChooser { .. }
        | ChooseAnnouncingOpponent { .. }
        | ClashCardPlacement { .. }
        | PhysicalContest { .. }
        | AuctionBid { .. }
        | VoteChoice { .. }
        | SeparatePilesChooseOpponent { .. }
        | SeparatePilesPartition { .. }
        | SeparatePilesChoice { .. }
        | SecretAgendaChoice { .. }
        | CompanionReveal { .. }
        | ChooseLegend { .. }
        | CommanderZoneChoice { .. }
        | BattleProtectorChoice { .. }
        | SectorAssignment { .. }
        | ProliferateChoice { .. }
        | TimeTravelChoice { .. }
        | ChooseObjectsSelection { .. }
        | CategoryChoice { .. }
        | EachPlayerCopyChosenSelection { .. }
        | KeepWithinTotalPowerChoice { .. }
        | KeepExactPermanentsChoice { .. }
        | CopyRetarget { .. }
        | AssignCombatDamage { .. }
        | AssignBlockerDamage { .. }
        | DistributeAmong { .. }
        | MoveCountersDistribution { .. }
        | RemoveCountersChoice { .. }
        | PayAmountChoice { .. }
        | RetargetChoice { .. }
        | CombatTaxPayment { .. }
        | PhyrexianPayment { .. } => Prompt::Unexpected,
    }
}

/// Drive through targets, ordering, and priority until the stack clears.
/// Each test supplies its own answer to any optional question.
fn resolve_stack(
    runner: &mut GameRunner,
    mut answer: impl FnMut(&mut GameRunner) -> GameAction,
) -> usize {
    let mut choices = 0;
    for _ in 0..120 {
        let state = runner.state();
        let action = match prompt(&state.waiting_for) {
            Prompt::Priority(_) if state.stack.is_empty() => return choices,
            Prompt::Priority(player) => {
                assert!(!state.players[player.0 as usize].is_eliminated);
                GameAction::PassPriority
            }
            Prompt::SelectTarget => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            Prompt::OrderTriggers(count) => GameAction::OrderTriggers {
                order: (0..count).collect(),
            },
            Prompt::Optional(player) => {
                assert_eq!(player, P0);
                choices += 1;
                answer(runner)
            }
            Prompt::Attackers | Prompt::Blockers | Prompt::SelectCards(..) | Prompt::Unexpected => {
                panic!("unexpected decision {:?}", state.waiting_for)
            }
        };
        runner.act(action).unwrap();
    }
    panic!("stack did not clear");
}

fn legacy_save(window: &str) -> PersistedGameState {
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(
        &include_bytes!("../fixtures/optional_loss_legacy_prompt.json.gz")[..],
    )
    .read_to_end(&mut json)
    .unwrap();
    let mut frames: std::collections::HashMap<String, PersistedGameState> =
        serde_json::from_slice(&json).unwrap();
    frames.remove(window).unwrap()
}

#[test]
fn restored_ascension_triggers_decline_loss_against_a_departed_player() {
    let mut runner = restore(legacy_save("priority"));
    let state = runner.state();
    assert_eq!(state.stack.len(), 3);
    let mut names: Vec<_> = state
        .stack
        .iter()
        .map(|entry| state.objects[&entry.source_id].name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["Bloodchief Ascension", "Bloodchief Ascension", "Mindcrank"]
    );
    assert!(state.players[1].is_eliminated);
    assert_eq!(state.players[0].life, 24);
    let turn = state.turn_number;
    resolve_stack(&mut runner, |_| {
        panic!("offered life loss against a departed player")
    });
    assert_eq!(runner.state().players[0].life, 24);
    assert_next_turn(&mut runner, turn, PlayerId(2));
}

fn assert_next_turn(runner: &mut GameRunner, turn: u32, next: PlayerId) {
    for _ in 0..160 {
        let state = runner.state();
        if state.turn_number > turn && state.phase == Phase::PreCombatMain {
            assert_eq!(state.active_player, next);
            return;
        }
        let action = match prompt(&state.waiting_for) {
            Prompt::Priority(player) => {
                assert!(!state.players[player.0 as usize].is_eliminated);
                GameAction::PassPriority
            }
            Prompt::Optional(_) => GameAction::DecideOptionalEffect { accept: false },
            Prompt::Attackers => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            Prompt::Blockers => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            Prompt::SelectTarget
            | Prompt::OrderTriggers(_)
            | Prompt::SelectCards(..)
            | Prompt::Unexpected => panic!("unexpected turn decision {:?}", state.waiting_for),
        };
        runner.act(action).unwrap();
    }
    panic!("surviving player did not receive the next turn");
}

fn spell(spell: &str, victim_life: i32, lock: Option<PlayerId>, double_loss: bool) -> GameRunner {
    let db = cards();
    let mut s = GameScenario::new_n_player(4, 11666);
    s.at_phase(Phase::PreCombatMain).with_life(P1, victim_life);
    if spell == "Thought Scour" {
        let asc = s.add_real_card(P0, "Bloodchief Ascension", Zone::Battlefield, &db);
        s.with_counter(asc, CounterType::Generic("quest".into()), 3);
        s.add_real_card(P0, "Island", Zone::Battlefield, &db);
    } else {
        for _ in 0..2 {
            s.add_real_card(P0, "Swamp", Zone::Battlefield, &db);
        }
    }
    if let Some(player) = lock {
        s.add_real_card(player, "Platinum Emperion", Zone::Battlefield, &db);
    }
    if double_loss {
        s.add_real_card(P0, "Bloodletter of Aclazotz", Zone::Battlefield, &db);
    }
    for player in 0..4 {
        for _ in 0..5 {
            s.add_real_card(PlayerId(player), "Forest", Zone::Library, &db);
        }
    }
    let object_id = s.add_real_card(P0, spell, Zone::Hand, &db);
    let mut r = s.build();
    r.act(GameAction::CastSpell {
        object_id,
        card_id: r.state().objects[&object_id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r
}

#[test]
fn ascension_uses_the_recipient_and_keeps_the_fixed_gain() {
    for (victim_life, lock, double, max_accepts, expected_prompts, p0, p1) in [
        (6, None, false, 2, 2, 24, 2),
        (6, Some(P1), false, 2, 0, 20, 6),
        (6, Some(P0), false, 2, 2, 20, 2),
        (1, None, false, 2, 1, 22, -1),
        (12, None, true, 1, 2, 22, 8),
        (12, None, false, 1, 2, 22, 10),
        (6, None, false, 0, 2, 20, 6),
    ] {
        let mut r = spell("Thought Scour", victim_life, lock, double);
        let mut n = 0;
        let count = resolve_stack(&mut r, |_| {
            n += 1;
            GameAction::DecideOptionalEffect {
                accept: n <= max_accepts,
            }
        });
        assert_eq!(
            (count, r.state().players[0].life, r.state().players[1].life),
            (expected_prompts, p0, p1),
            "starting life {victim_life}, lock {lock:?}, double {double}, accept {max_accepts}"
        );
    }
}

#[test]
fn remembered_accept_does_not_apply_after_the_recipient_leaves() {
    let mut r = spell("Thought Scour", 1, None, false);
    let count = resolve_stack(&mut r, |_| GameAction::DecideOptionalEffectAndRemember {
        choice: AutoMayChoice::Accept,
        scope: Default::default(),
    });
    assert_eq!(count, 1);
    assert!(r.state().players[1].is_eliminated);
    assert_eq!(r.state().players[0].life, 22);
}

#[test]
fn accepting_a_restored_stale_question_cannot_grant_life() {
    let mut r = restore(legacy_save("optional"));
    assert!(r.state().players[1].is_eliminated);
    assert_eq!(r.state().players[0].life, 24);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    resolve_stack(&mut r, |_| {
        panic!("a later residual trigger offered life loss")
    });
    assert_eq!(r.state().players[0].life, 24);
}

#[test]
fn restored_live_questions_recheck_the_subject_before_committing() {
    for (frame, remaining_prompts, totals) in [("locked", 0, (20, 6)), ("live", 1, (22, 4))] {
        let mut r = restore(legacy_save(frame));
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        assert!(!r.state().players[1].is_eliminated);
        let turn = r.state().turn_number;
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        let count = resolve_stack(&mut r, |_| GameAction::DecideOptionalEffect {
            accept: false,
        });
        assert_eq!(count, remaining_prompts);
        assert_eq!(
            (r.state().players[0].life, r.state().players[1].life),
            totals
        );
        assert_next_turn(&mut r, turn, P1);
    }
}

#[test]
fn shock_mindcrank_and_ascension_resolve_to_the_next_surviving_turn() {
    let db = cards();
    for (quest_counters, accepts, offers, totals, next) in [
        (3, usize::MAX, 2, (24, 0), PlayerId(2)),
        (3, 0, 2, (20, 4), P1),
        (3, 1, 4, (22, 2), P1),
        (2, usize::MAX, 0, (20, 4), P1),
    ] {
        let mut s = GameScenario::new_n_player(4, 11666);
        s.at_phase(Phase::PreCombatMain).with_life(P1, 6);
        let asc = s.add_real_card(P0, "Bloodchief Ascension", Zone::Battlefield, &db);
        s.with_counter(asc, CounterType::Generic("quest".into()), quest_counters);
        s.add_real_card(P0, "Mindcrank", Zone::Battlefield, &db);
        s.add_real_card(P0, "Mountain", Zone::Battlefield, &db);
        for p in 0..4 {
            for _ in 0..14 {
                s.add_real_card(PlayerId(p), "Forest", Zone::Library, &db);
            }
        }
        let shock = s.add_real_card(P0, "Shock", Zone::Hand, &db);
        let mut r = s.build();
        let turn = r.state().turn_number;
        r.act(GameAction::CastSpell {
            object_id: shock,
            card_id: r.state().objects[&shock].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        let mut count = 0;
        let actual = resolve_stack(&mut r, |runner| {
            assert!(
                matches!(runner.state().waiting_for,WaitingFor::OptionalEffectChoice{source_id,..} if source_id==asc)
            );
            assert!(!runner.state().players[1].is_eliminated);
            count += 1;
            GameAction::DecideOptionalEffect {
                accept: count <= accepts,
            }
        });
        assert_eq!(actual, offers);
        assert_eq!(
            (r.state().players[0].life, r.state().players[1].life),
            totals
        );
        assert_next_turn(&mut r, turn, next);
    }
}

#[test]
fn sovereigns_bite_resolves_its_unconditional_gain_under_emperion() {
    for (lock, remaining) in [(None, 3), (Some(P1), 6)] {
        let mut r = spell("Sovereign's Bite", 6, lock, false);
        resolve_stack(&mut r, |_| panic!("mandatory loss offered a choice"));
        assert_eq!(
            (r.state().players[0].life, r.state().players[1].life),
            (23, remaining)
        );
    }
}

#[test]
fn ob_nixilis_counters_depend_on_its_target_being_able_to_lose_life() {
    let db = cards();
    for (locked, prompts, counters, victim_life) in [(true, 0, 0, 20), (false, 1, 3, 17)] {
        let mut s = GameScenario::new_n_player(4, 11666);
        s.at_phase(Phase::PreCombatMain);
        let ob = s.add_real_card(P0, "Ob Nixilis, the Fallen", Zone::Battlefield, &db);
        let land = s.add_real_card(P0, "Forest", Zone::Hand, &db);
        if locked {
            s.add_real_card(P1, "Platinum Emperion", Zone::Battlefield, &db);
        }
        let mut r = s.build();
        r.act(GameAction::PlayLand {
            object_id: land,
            card_id: r.state().objects[&land].card_id,
        })
        .unwrap();
        assert_eq!(
            resolve_stack(&mut r, |_| GameAction::DecideOptionalEffect {
                accept: true
            }),
            prompts
        );
        assert_eq!(
            r.state().objects[&ob]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            counters
        );
        assert_eq!(r.state().players[1].life, victim_life);
    }
}

/// The number-election head currently carries no declared target on the imported
/// card. Exercise its printed continuation with the opponent and elected number
/// supplied by its parent, including the actual sacrifice on "if you don't".
#[test]
fn choice_of_damnations_zero_loss_and_negative_rider() {
    use engine::types::ability::{
        AggregateFunction, ChosenAttribute, Effect, PlayerScope, QuantityExpr, QuantityRef,
        TargetFilter,
    };
    let db = cards();
    for (number, accept, prompts, permanents) in
        [(0, true, 1, 1), (0, false, 1, 0), (1, true, 0, 1)]
    {
        let mut s = GameScenario::new();
        let source = s.add_real_card(P0, "Choice of Damnations", Zone::Hand, &db);
        let emperor = s.add_real_card(P1, "Platinum Emperion", Zone::Battlefield, &db);
        let forest = (number == 1).then(|| s.add_real_card(P1, "Forest", Zone::Battlefield, &db));
        let mut r = s.build();
        let head = &r.state().objects[&source].abilities[0];
        let definition = head.sub_ability.as_ref().unwrap();
        let mut loss = engine::game::ability_utils::build_resolved_from_def(definition, source, P0);
        assert!(matches!(
            &loss.effect,
            Effect::LoseLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::PlayerChosenNumber {
                        player: PlayerScope::AllPlayers {
                            aggregate: AggregateFunction::Max,
                            exclude: None,
                        }
                    }
                },
                target: Some(TargetFilter::ParentTargetController)
            }
        ));
        assert!(loss.optional);
        // The printed clauses both refer to the same opponent. Supply the
        // missing upstream announcement to each reader; the sacrifice still
        // selects its own permanent at resolution.
        loss.targets = vec![TargetRef::Player(P1)];
        loss.sub_ability.as_mut().unwrap().targets = vec![TargetRef::Player(P1)];
        // The loss reads the number the opponent chose. "All but that many" is still
        // parsed as exactly one permanent.
        r.state_mut().players[1]
            .chosen_attributes
            .push(ChosenAttribute::Number(number as u32));
        engine::game::effects::resolve_ability_chain(r.state_mut(), &loss, &mut vec![], 1).unwrap();
        let mut choices = 0;
        for _ in 0..12 {
            let a = match prompt(&r.state().waiting_for) {
                Prompt::Optional(player) => {
                    assert_eq!(player, P0);
                    choices += 1;
                    GameAction::DecideOptionalEffect { accept }
                }
                Prompt::SelectCards(player, cards) => {
                    assert_eq!(player, P1);
                    let id = forest.unwrap_or(emperor);
                    assert!(cards.contains(&id));
                    GameAction::SelectCards { cards: vec![id] }
                }
                Prompt::Priority(_) => break,
                Prompt::SelectTarget
                | Prompt::OrderTriggers(_)
                | Prompt::Attackers
                | Prompt::Blockers
                | Prompt::Unexpected => panic!("unexpected {:?}", r.state().waiting_for),
            };
            r.act(a).unwrap();
        }
        assert_eq!(choices, prompts);
        let remaining = [Some(emperor), forest]
            .into_iter()
            .flatten()
            .filter(|id| r.state().objects[id].zone == Zone::Battlefield)
            .count();
        assert_eq!(remaining, permanents, "number {number}, accepted {accept}");
        assert_eq!(r.state().players[1].life, 20);
    }
}
