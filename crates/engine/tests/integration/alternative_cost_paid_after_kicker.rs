//! CR 601.2b + CR 601.2h (phase-rs/phase#10872): a spell's alternative cost and its optional
//! additional costs are all announced before any of the total cost is paid. The {E} of Primal
//! Prayers and the evidence of Conspiracy Unraveler are therefore still unpaid while the kicker,
//! replicate, or choice-between-costs prompt is open, and are paid exactly once whatever the
//! answer.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AdditionalCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::{ExileCostSourceZone, Zone};

use crate::support::shared_card_db as load_db;

fn mana(kinds: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .flat_map(|&(kind, count)| vec![ManaUnit::new(kind, ObjectId(9_900), false, vec![]); count])
        .collect()
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast starts");
}

fn decide(runner: &mut GameRunner, pay: bool) {
    runner
        .act(GameAction::DecideOptionalCost {
            index: usize::from(!pay),
        })
        .expect("the answer is accepted");
}

fn energy(runner: &GameRunner) -> u32 {
    runner.state().players[0].energy
}

fn pool(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

fn assert_kicker_prompt(runner: &GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                player: P0,
                cost: AdditionalCost::Kicker { .. },
                ..
            }
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

/// The cast is finished: `spell` is on the stack and P0 has priority, kicked `kickers` times.
fn assert_committed(runner: &GameRunner, spell: ObjectId, kickers: usize) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&spell].kickers_paid.len(), kickers);
}

/// P0 has Primal Prayers, `energy` {E}, `floating` mana, Gnarlid Colony in hand and the named
/// `lands`, at `phase` of their turn.
fn prayers_board(
    phase: Phase,
    energy: u32,
    floating: &[(ManaType, usize)],
    lands: &[&str],
) -> (GameRunner, ObjectId) {
    let db = load_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    scenario.add_real_card(P0, "Primal Prayers", Zone::Battlefield, db);
    for land in lands {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let colony = scenario.add_real_card(P0, "Gnarlid Colony", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(floating));
    let mut runner = scenario.build();
    runner.state_mut().players[0].energy = energy;
    (runner, colony)
}

/// Casts Gnarlid Colony for {E} up to its kicker prompt. In the upkeep Primal Prayers' cost is
/// the only one that allows the cast; in the main phase it is offered beside the mana cost.
fn cast_for_energy(runner: &mut GameRunner, colony: ObjectId) {
    cast(runner, colony);
    if runner.state().phase == Phase::PreCombatMain {
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::OptionalCostChoice { cost: AdditionalCost::Choice(costs), .. }
                    if matches!(costs.first(), Some(AbilityCost::PayEnergy { .. }))
            ),
            "{:?}",
            runner.state().waiting_for
        );
        decide(runner, true);
    }
}

const FIVE_GREEN: [(ManaType, usize); 1] = [(ManaType::Green, 5)];

#[test]
fn primal_prayers_energy_is_paid_after_the_kicker_answer() {
    for phase in [Phase::Upkeep, Phase::PreCombatMain] {
        for kick in [false, true] {
            let (mut runner, colony) = prayers_board(phase, 2, &FIVE_GREEN, &[]);
            cast_for_energy(&mut runner, colony);
            assert_kicker_prompt(&runner);
            assert_eq!(energy(&runner), 2, "{phase:?}: nothing is paid yet");
            assert_eq!(pool(&runner), 5);

            decide(&mut runner, kick);

            assert_committed(&runner, colony, usize::from(kick));
            assert_eq!(energy(&runner), 1, "{phase:?} kick={kick}");
            assert_eq!(runner.state().players[0].energy_paid_or_lost_this_turn, 1);
            assert_eq!(pool(&runner), if kick { 2 } else { 5 });
        }
    }
}

/// CR 734.1: a cast abandoned at the kicker prompt pays nothing.
#[test]
fn cast_abandoned_at_the_kicker_prompt_keeps_the_energy() {
    for phase in [Phase::Upkeep, Phase::PreCombatMain] {
        let (mut runner, colony) = prayers_board(phase, 2, &FIVE_GREEN, &[]);
        cast_for_energy(&mut runner, colony);
        assert_kicker_prompt(&runner);
        assert_eq!(energy(&runner), 2, "{phase:?}");

        runner.act(GameAction::CancelCast).expect("the cancel");

        assert_eq!(energy(&runner), 2, "{phase:?}");
        assert_eq!(runner.state().players[0].energy_paid_or_lost_this_turn, 0);
        assert_eq!(pool(&runner), 5);
        assert_eq!(runner.state().objects[&colony].zone, Zone::Hand);
    }
}

/// CR 118.3 + CR 601.2h: the {E} owed for the alternative cost can't also pay for Aether Hub's
/// "{T}, Pay {E}: Add one mana of any color". The kicker's {G} comes only from the Hub, so the
/// kicker is offered with two energy and not with one.
#[test]
fn owed_energy_does_not_fund_the_kickers_mana() {
    for phase in [Phase::Upkeep, Phase::PreCombatMain] {
        for available in [1, 2] {
            let (mut runner, colony) = prayers_board(
                phase,
                available,
                &[(ManaType::Colorless, 2)],
                &["Aether Hub"],
            );
            cast_for_energy(&mut runner, colony);
            let kick = available == 2;
            if kick {
                assert_kicker_prompt(&runner);
                assert_eq!(energy(&runner), 2, "{phase:?}");
                decide(&mut runner, true);
            }
            assert_committed(&runner, colony, usize::from(kick));
            assert_eq!(energy(&runner), 0, "{phase:?} energy={available}");
            assert_eq!(pool(&runner), if kick { 0 } else { 2 });
        }
    }
}

/// P0 has Conspiracy Unraveler, `spell` in hand, and Expropriate (mana value 9) and Pyromatics
/// (mana value 2) in the graveyard; P1 has a creature, the `target`.
struct EvidenceBoard {
    runner: GameRunner,
    spell: ObjectId,
    evidence: [ObjectId; 2],
    target: ObjectId,
}

fn evidence_board(spell: &str, floating: &[(ManaType, usize)]) -> EvidenceBoard {
    let db = load_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Conspiracy Unraveler", Zone::Battlefield, db);
    let evidence = ["Expropriate", "Pyromatics"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db));
    let target = scenario.add_creature(P1, "Bystander", 2, 9).id();
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(floating));
    EvidenceBoard {
        runner: scenario.build(),
        spell,
        evidence,
        target,
    }
}

impl EvidenceBoard {
    /// Casts `spell`, aiming it at `target` when it asks before any cost, and elects the evidence.
    fn cast_for_evidence(&mut self) {
        cast(&mut self.runner, self.spell);
        if matches!(
            self.runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            self.choose_target();
        }
        assert!(
            matches!(
                &self.runner.state().waiting_for,
                WaitingFor::OptionalCostChoice { cost: AdditionalCost::Choice(costs), .. }
                    if matches!(costs.first(), Some(AbilityCost::CollectEvidence { amount: 10 }))
            ),
            "{:?}",
            self.runner.state().waiting_for
        );
        decide(&mut self.runner, true);
    }

    fn choose_target(&mut self) {
        self.runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(self.target)),
            })
            .expect("the target is legal");
    }

    /// Answers the rest of the cast (the first mode, `target`, the evidence) and returns how
    /// often each of target and evidence was asked for.
    fn finish(&mut self) -> (usize, usize) {
        let (mut targets, mut evidence) = (0, 0);
        for _ in 0..8 {
            let action = match &self.runner.state().waiting_for {
                WaitingFor::ModeChoice { .. } => GameAction::SelectModes { indices: vec![0] },
                WaitingFor::TargetSelection { .. } => {
                    targets += 1;
                    self.choose_target();
                    continue;
                }
                WaitingFor::CollectEvidenceChoice { .. } => {
                    evidence += 1;
                    GameAction::SelectCards {
                        cards: self.evidence.to_vec(),
                    }
                }
                _ => break,
            };
            self.runner.act(action).expect("the answer is accepted");
        }
        (targets, evidence)
    }

    fn assert_evidence_in(&self, zone: Zone) {
        for id in self.evidence {
            assert_eq!(self.runner.state().objects[&id].zone, zone);
        }
    }
}

/// CR 601.2b: the same order for a kicker announced before the spell's targets (Bloodchief's
/// Thirst) or its modes (Inscription of Abundance). The evidence stays owed through the later
/// declarations and is collected once.
#[test]
fn collected_evidence_is_paid_after_a_kicker_announced_before_modes_or_targets() {
    // Each kicker costs exactly the three floating mana.
    for (name, floating) in [
        ("Bloodchief's Thirst", (ManaType::Black, 3)),
        ("Inscription of Abundance", (ManaType::Green, 3)),
    ] {
        for kick in [false, true] {
            let mut board = evidence_board(name, &[floating]);
            board.cast_for_evidence();
            assert_kicker_prompt(&board.runner);
            board.assert_evidence_in(Zone::Graveyard);

            decide(&mut board.runner, kick);
            let (targets, evidence) = board.finish();

            // Unkicked, Bloodchief's Thirst has one legal target, chosen for P0.
            let asks_target = kick || name == "Inscription of Abundance";
            assert_eq!(
                (targets, evidence),
                (usize::from(asks_target), 1),
                "{name} kick={kick}"
            );
            assert_committed(&board.runner, board.spell, usize::from(kick));
            board.assert_evidence_in(Zone::Exile);
            assert_eq!(
                pool(&board.runner),
                if kick { 0 } else { 3 },
                "{name} kick={kick}: the printed mana cost is not paid"
            );
        }
    }
}

/// CR 118.9 + CR 702.33d: the evidence pays an alternative cost, not the kicker, so an unkicked
/// Shivan Fire deals 2 damage and a kicked one 4.
#[test]
fn collected_evidence_does_not_count_as_a_paid_kicker() {
    for (kick, damage) in [(false, 2), (true, 4)] {
        let mut board = evidence_board("Shivan Fire", &[(ManaType::Red, 4)]);
        board.cast_for_evidence();
        assert_kicker_prompt(&board.runner);
        decide(&mut board.runner, kick);
        assert_eq!(board.finish(), (0, 1));
        assert_committed(&board.runner, board.spell, usize::from(kick));

        board.runner.advance_until_stack_empty();

        assert_eq!(
            board.runner.state().objects[&board.target].damage_marked(Reader::Outside),
            damage,
            "kick={kick}"
        );
    }
}

/// CR 702.56a: replicate is one more optional cost announced before anything is paid.
#[test]
fn collected_evidence_is_paid_after_the_replicate_answer() {
    let mut board = evidence_board("Pyromatics", &[(ManaType::Red, 2)]);
    board.cast_for_evidence();
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Optional { .. },
                ..
            }
        ),
        "{:?}",
        board.runner.state().waiting_for
    );
    board.assert_evidence_in(Zone::Graveyard);

    decide(&mut board.runner, true);
    let (targets, evidence) = board.finish();

    assert_eq!((targets, evidence), (1, 1));
    assert_eq!(board.runner.state().objects[&board.spell].zone, Zone::Stack);
    board.assert_evidence_in(Zone::Exile);
    assert_eq!(
        pool(&board.runner),
        0,
        "one replicate payment of {{1}}{{R}}"
    );
}

/// CR 601.2b + CR 601.2h: a Choice between additional costs (Soaring Stoneglider: exile two cards
/// from your graveyard or pay {1}{W}) is announced before Primal Prayers' {E} is paid. The energy
/// stays unpaid at the exile-or-pay prompt and is paid once after either answer.
#[test]
fn primal_prayers_energy_is_paid_after_a_choice_between_additional_costs() {
    let db = load_db().expect("the committed integration card fixture loads");
    for phase in [Phase::Upkeep, Phase::PreCombatMain] {
        for exile_branch in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(phase);
            scenario.add_real_card(P0, "Primal Prayers", Zone::Battlefield, db);
            let gy = ["Expropriate", "Pyromatics"]
                .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db));
            let glider = scenario.add_real_card(P0, "Soaring Stoneglider", Zone::Hand, db);
            // {W}{W}{W} pays both the printed {2}{W} (so main phase offers {E} beside it) and the
            // {1}{W} Choice branch.
            scenario.with_mana_pool(P0, mana(&[(ManaType::White, 3)]));
            let mut runner = scenario.build();
            runner.state_mut().players[0].energy = 2;

            cast_for_energy(&mut runner, glider);
            assert!(
                matches!(
                    &runner.state().waiting_for,
                    WaitingFor::OptionalCostChoice {
                        player: P0,
                        cost: AdditionalCost::Choice(costs),
                        ..
                    } if matches!(
                        costs.as_slice(),
                        [AbilityCost::Exile { count: 2, .. }, AbilityCost::Mana { .. }]
                    )
                ),
                "{phase:?} exile_branch={exile_branch}: {:?}",
                runner.state().waiting_for
            );
            assert_eq!(
                energy(&runner),
                2,
                "{phase:?}: {{E}} is unpaid at the Choice prompt"
            );
            assert_eq!(pool(&runner), 3);
            for id in gy {
                assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
            }

            decide(&mut runner, exile_branch);
            if exile_branch {
                assert!(
                    matches!(
                        runner.state().waiting_for,
                        WaitingFor::PayCost {
                            player: P0,
                            kind: PayCostKind::ExileFromZone {
                                zone: ExileCostSourceZone::Graveyard,
                            },
                            count: 2,
                            ..
                        }
                    ),
                    "{phase:?}: {:?}",
                    runner.state().waiting_for
                );
                assert_eq!(
                    energy(&runner),
                    2,
                    "{phase:?}: {{E}} stays unpaid until the exile selection is made"
                );
                runner
                    .act(GameAction::SelectCards { cards: gy.to_vec() })
                    .expect("the two graveyard cards are legal exile targets");
            }

            assert_committed(&runner, glider, 0);
            assert_eq!(energy(&runner), 1, "{phase:?} exile_branch={exile_branch}");
            assert_eq!(runner.state().players[0].energy_paid_or_lost_this_turn, 1);
            assert_eq!(
                pool(&runner),
                if exile_branch { 3 } else { 1 },
                "{phase:?} exile_branch={exile_branch}: printed {{2}}{{W}} is not paid"
            );
            let expected_gy_zone = if exile_branch {
                Zone::Exile
            } else {
                Zone::Graveyard
            };
            for id in gy {
                assert_eq!(
                    runner.state().objects[&id].zone,
                    expected_gy_zone,
                    "{phase:?} exile_branch={exile_branch}"
                );
            }
        }
    }
}

/// CR 601.2b + CR 601.2h: when a spell with a printed kicker also has a granted pre-target
/// keyword cost (Anhelo, the Painter's casualty 2 or Djinn Illuminatus's replicate), an elected
/// alternative cost (Conspiracy Unraveler's collect evidence 10) stays unpaid across the granted
/// keyword prompt and target selection until the kicker prompt is answered, then is collected
/// exactly once.
#[test]
fn collected_evidence_is_paid_after_kicker_behind_granted_casualty_or_replicate() {
    let db = load_db().expect("the committed integration card fixture loads");
    for granter in ["Anhelo, the Painter", "Djinn Illuminatus"] {
        for kick in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_real_card(P0, "Conspiracy Unraveler", Zone::Battlefield, db);
            scenario.add_real_card(P0, granter, Zone::Battlefield, db);
            if granter == "Anhelo, the Painter" {
                scenario.add_creature(P0, "Casualty Fodder", 2, 2);
            }
            let evidence = ["Expropriate", "Pyromatics"]
                .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db));
            let target = scenario.add_creature(P1, "Bystander", 2, 9).id();
            let spell = scenario.add_real_card(P0, "Shivan Fire", Zone::Hand, db);
            // {R}{R}{R}{R}{R} covers both {4} kicker and {R} replicate so both are offerable.
            scenario.with_mana_pool(P0, mana(&[(ManaType::Red, 5)]));
            let mut board = EvidenceBoard {
                runner: scenario.build(),
                spell,
                evidence,
                target,
            };

            board.cast_for_evidence();
            // Prompt 1: granted casualty or replicate before targets; evidence still in graveyard.
            assert!(
                matches!(
                    board.runner.state().waiting_for,
                    WaitingFor::OptionalCostChoice {
                        player: P0,
                        cost: AdditionalCost::Optional { .. },
                        ..
                    }
                ),
                "{granter} kick={kick}: {:?}",
                board.runner.state().waiting_for
            );
            board.assert_evidence_in(Zone::Graveyard);
            decide(&mut board.runner, false);

            // Prompt 2: target selection; evidence is still in graveyard.
            assert!(
                matches!(
                    board.runner.state().waiting_for,
                    WaitingFor::TargetSelection { .. }
                ),
                "{granter} kick={kick}: {:?}",
                board.runner.state().waiting_for
            );
            board.assert_evidence_in(Zone::Graveyard);
            board.choose_target();

            // Prompt 3: printed kicker; both evidence cards are STILL in graveyard.
            assert_kicker_prompt(&board.runner);
            board.assert_evidence_in(Zone::Graveyard);
            decide(&mut board.runner, kick);

            // Prompt 4: collect evidence once, then commit.
            let (targets, evidence_prompts) = board.finish();
            assert_eq!(
                (targets, evidence_prompts),
                (0, 1),
                "{granter} kick={kick}: evidence must be collected once after kicker"
            );
            assert_committed(&board.runner, board.spell, usize::from(kick));
            board.assert_evidence_in(Zone::Exile);
            assert_eq!(
                pool(&board.runner),
                if kick { 1 } else { 5 },
                "{granter} kick={kick}: printed {{R}} is not paid"
            );

            board.runner.advance_until_stack_empty();
            assert_eq!(
                board.runner.state().objects[&board.target].damage_marked(Reader::Outside),
                if kick { 4 } else { 2 },
                "{granter} kick={kick}"
            );
        }
    }
}

/// CR 601.2b + CR 601.2h: when a spell with NO printed kicker takes the `keyword_queue_before_targets`
/// route (Lightning Bolt with Anhelo, the Painter) and Conspiracy Unraveler's evidence is deferred
/// across targeting, the post-target authority must still collect the evidence once rather than
/// dropping it on the no-additional-cost fallthrough.
#[test]
fn collected_evidence_carried_across_casualty_without_kicker_is_still_paid() {
    let db = load_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Conspiracy Unraveler", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    scenario.add_creature(P0, "Casualty Fodder", 2, 2);
    let evidence = ["Expropriate", "Pyromatics"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db));
    let target = scenario.add_creature(P1, "Bystander", 2, 9).id();
    let spell = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Red, 1)]));
    let mut board = EvidenceBoard {
        runner: scenario.build(),
        spell,
        evidence,
        target,
    };

    board.cast_for_evidence();
    // Decline Casualty 2.
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                player: P0,
                cost: AdditionalCost::Optional { .. },
                ..
            }
        ),
        "{:?}",
        board.runner.state().waiting_for
    );
    board.assert_evidence_in(Zone::Graveyard);
    decide(&mut board.runner, false);

    // Choose target; evidence is still in graveyard before target selection finishes.
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "{:?}",
        board.runner.state().waiting_for
    );
    board.assert_evidence_in(Zone::Graveyard);
    board.choose_target();

    let (targets, evidence_prompts) = board.finish();
    assert_eq!((targets, evidence_prompts), (0, 1));
    assert_committed(&board.runner, board.spell, 0);
    board.assert_evidence_in(Zone::Exile);
    assert_eq!(pool(&board.runner), 1, "printed {{R}} is not paid");
}
