//! Back for Seconds — "Bargain (You may sacrifice an artifact, enchantment,
//! or token as you cast this spell.) Return up to two target creature cards
//! from your graveyard to your hand. If this spell was bargained, you may put
//! one of those cards with mana value 4 or less onto the battlefield instead
//! of putting it into your hand." (CR 702.166a + CR 614.1a + CR 608.2c).
//!
//! The graveyard stages one MV-2 creature and one MV-5 creature. Unbargained,
//! both return to hand with no further prompts. Bargained, the instead-branch
//! offers only the MV-2 card for the battlefield; the MV-5 card stays in hand.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const BACK_FOR_SECONDS: &str = "Bargain (You may sacrifice an artifact, enchantment, or token as you cast this spell.)\nReturn up to two target creature cards from your graveyard to your hand. If this spell was bargained, you may put one of those cards with mana value 4 or less onto the battlefield instead of putting it into your hand.";

const TORMOD: &str = "Whenever one or more cards leave your graveyard, create a tapped 2/2 black Zombie creature token.\nPartner (You can have two commanders if both have partner.)";

const PRIEST: &str =
    "Flash\nIf a nontoken creature would enter and it wasn't cast, exile it instead.";

const CAGE: &str = "Creature cards in graveyards and libraries can't enter the battlefield.\nPlayers can't cast spells from graveyards or libraries.";

struct BackBoard {
    cheap: ObjectId,
    pricey: ObjectId,
    fodder: ObjectId,
    spell: ObjectId,
}

fn flood_mana(runner: &mut GameRunner) {
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for ty in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Green,
        ManaType::Red,
        ManaType::Colorless,
    ] {
        for _ in 0..12 {
            pool.add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
        }
    }
}

fn setup() -> (GameRunner, BackBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut cheap_builder = scenario.add_creature_to_graveyard(P0, "Cheap Creature", 2, 2);
    cheap_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic: 2,
    });
    let cheap = cheap_builder.id();
    let mut pricey_builder = scenario.add_creature_to_graveyard(P0, "Pricey Creature", 5, 5);
    pricey_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic: 5,
    });
    let pricey = pricey_builder.id();
    let fodder = scenario
        .add_artifact_from_oracle(P0, "Fodder Trinket", "")
        .id();
    let mut spell_builder = scenario.add_spell_to_hand(P0, "Back for Seconds", false);
    spell_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 2,
    });
    spell_builder.from_oracle_text_with_keywords(&["bargain"], BACK_FOR_SECONDS);
    let spell = spell_builder.id();
    let mut runner = scenario.build();
    flood_mana(&mut runner);
    (
        runner,
        BackBoard {
            cheap,
            pricey,
            fodder,
            spell,
        },
    )
}

/// Drive the resolving spell to quiescence: pass priorities, accept the
/// instead-choice, and pick the offered card for the battlefield.
fn resolve_with_battlefield_pick(runner: &mut GameRunner, pick: ObjectId) {
    for _ in 0..30 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the instead-choice");
            }
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(
                    cards,
                    vec![pick],
                    "only the MV-capped card is offered for the battlefield, got {cards:?}"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![pick] })
                    .expect("put the capped card onto the battlefield");
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
    }
    panic!("spell never finished resolving");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Spell,
    Activated,
    Triggered,
    Other,
}

/// The stack, bottom to top, as (kind, source, controller).
fn stack(r: &GameRunner) -> Vec<(Kind, ObjectId, PlayerId)> {
    r.state()
        .stack
        .iter()
        .map(|entry| {
            let kind = match &entry.kind {
                StackEntryKind::Spell { .. } => Kind::Spell,
                StackEntryKind::ActivatedAbility { .. } => Kind::Activated,
                StackEntryKind::TriggeredAbility { .. } => Kind::Triggered,
                _ => Kind::Other,
            };
            (kind, entry.source_id, entry.controller)
        })
        .collect()
}

fn stack_triggers_from(r: &GameRunner, source: ObjectId) -> usize {
    stack(r)
        .iter()
        .filter(|(kind, src, _)| *kind == Kind::Triggered && *src == source)
        .count()
}

/// P0's Zombie tokens on the battlefield (Tormod's "create a tapped 2/2 black
/// Zombie creature token").
fn zombie_tokens(runner: &GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.is_token
                && object.name == "Zombie"
                && object.controller == P0
                && object.zone == Zone::Battlefield
        })
        .count()
}

/// Drive like `resolve_with_battlefield_pick`, tracking the most triggers
/// from `trigger_source` ever simultaneously on the stack.
fn resolve_with_battlefield_pick_and_trigger_watch(
    runner: &mut GameRunner,
    pick: ObjectId,
    trigger_source: ObjectId,
) -> usize {
    let mut max_triggers = 0;
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the instead-choice");
            }
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(
                    cards,
                    vec![pick],
                    "only the MV-capped card is offered for the battlefield, got {cards:?}"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![pick] })
                    .expect("put the capped card onto the battlefield");
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        }
        max_triggers = max_triggers.max(stack_triggers_from(runner, trigger_source));
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return max_triggers;
        }
    }
    panic!("spell never finished resolving");
}

/// Drive a bargained Back for Seconds whose instead-offer must never open
/// (the pool is empty so the branch auto-declines): pass priorities only,
/// panicking if either instead prompt appears.
fn drive_instead_never_opens(runner: &mut GameRunner) {
    for _ in 0..30 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::OptionalEffectChoice { .. } => {
                panic!("the instead-offer must never open when the pool is empty")
            }
            WaitingFor::ChooseFromZoneChoice { .. } => {
                panic!("the battlefield pick must never open when the pool is empty")
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
    }
    panic!("spell never finished resolving");
}

struct BoardPlus {
    cheap: ObjectId,
    pricey: ObjectId,
    fodder: ObjectId,
    spell: ObjectId,
    tormod: Option<ObjectId>,
}

#[derive(Default)]
struct SetupOptions {
    tormod: bool,
    priest: bool,
    cage: bool,
    two_pricey: bool,
}

/// `setup` plus optional battlefield/table extras for the trigger and gate
/// rows. With `two_pricey`, `cheap` is a second MV-5 creature ("Pricey
/// Creature B") instead of the MV-2 one.
fn setup_plus(opts: SetupOptions) -> (GameRunner, BoardPlus) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (first_name, first_mv): (&str, u32) = if opts.two_pricey {
        ("Pricey Creature B", 5)
    } else {
        ("Cheap Creature", 2)
    };
    let mut cheap_builder =
        scenario.add_creature_to_graveyard(P0, first_name, first_mv as i32, first_mv as i32);
    cheap_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic: first_mv,
    });
    let cheap = cheap_builder.id();
    let mut pricey_builder = scenario.add_creature_to_graveyard(P0, "Pricey Creature", 5, 5);
    pricey_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic: 5,
    });
    let pricey = pricey_builder.id();
    let fodder = scenario
        .add_artifact_from_oracle(P0, "Fodder Trinket", "")
        .id();
    let tormod = if opts.tormod {
        Some(
            scenario
                .add_creature_from_oracle(P0, "Tormod, the Desecrator", 4, 2, TORMOD)
                .id(),
        )
    } else {
        None
    };
    if opts.priest {
        scenario.add_creature_from_oracle(P0, "Containment Priest", 2, 2, PRIEST);
    }
    if opts.cage {
        scenario.add_artifact_from_oracle(P1, "Grafdigger's Cage", CAGE);
    }
    let mut spell_builder = scenario.add_spell_to_hand(P0, "Back for Seconds", false);
    spell_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 2,
    });
    spell_builder.from_oracle_text_with_keywords(&["bargain"], BACK_FOR_SECONDS);
    let spell = spell_builder.id();
    let mut runner = scenario.build();
    flood_mana(&mut runner);
    (
        runner,
        BoardPlus {
            cheap,
            pricey,
            fodder,
            spell,
            tormod,
        },
    )
}

/// Unbargained: both targets return to hand, nothing hits the battlefield, and
/// no instead-prompt ever appears. CR 603.2c: the single return is one
/// graveyard-leaving event, so Tormod triggers exactly once.
#[test]
fn back_for_seconds_unbargained_returns_both_to_hand() {
    let (mut runner, board) = setup_plus(SetupOptions {
        tormod: true,
        ..Default::default()
    });
    let tormod = board.tormod.expect("tormod aboard");
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .decline_optional()
        .commit();
    let mut max_triggers = 0;
    for _ in 0..30 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            other => panic!("unexpected pause in an unbargained return, got {other:?}"),
        }
        max_triggers = max_triggers.max(stack_triggers_from(&runner, tormod));
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
    }

    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Hand,
        "cheap target returns to hand"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "pricey target returns to hand"
    );
    assert_eq!(
        max_triggers, 1,
        "one simultaneous return triggers Tormod exactly once"
    );
    assert_eq!(
        zombie_tokens(&runner),
        1,
        "exactly one Zombie token after the drain"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// Bargained: the MV-2 card is offered for the battlefield instead of hand
/// while the MV-5 card stays in hand — the cap, not the choice, excludes it.
#[test]
fn back_for_seconds_bargained_puts_only_the_capped_card_onto_the_battlefield() {
    let (mut runner, board) = setup();
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    assert_eq!(
        runner.state().objects[&board.fodder].zone,
        Zone::Graveyard,
        "bargain sacrifices the artifact"
    );
    resolve_with_battlefield_pick(&mut runner, board.cheap);

    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Battlefield,
        "capped card enters the battlefield instead of hand"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "over-cap card stays in hand"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 614.1a: "instead of putting it into your hand" moves the chosen card
/// directly from graveyard to battlefield (never through hand), so the move
/// emits a single `ZoneChanged { from: Graveyard, to: Battlefield }` event.
#[test]
fn back_for_seconds_moves_chosen_card_directly_from_graveyard_to_battlefield() {
    let (mut runner, board) = setup();
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();

    let mut zone_moves: Vec<(ObjectId, Option<Zone>, Zone)> = Vec::new();
    for _ in 0..30 {
        let step_events = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                let mut evs = runner.act(GameAction::PassPriority).expect("pass").events;
                if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                    && !runner.state().stack.is_empty()
                {
                    evs.extend(runner.act(GameAction::PassPriority).expect("pass").events);
                }
                evs
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the instead-choice")
                    .events
            }
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(cards, vec![board.cheap]);
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![board.cheap],
                    })
                    .expect("put the capped card onto the battlefield")
                    .events
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        };
        for ev in step_events {
            if let GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                ..
            } = ev
            {
                zone_moves.push((object_id, from, to));
            }
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
    }

    let cheap_moves: Vec<_> = zone_moves
        .iter()
        .filter(|(id, _, _)| *id == board.cheap)
        .map(|(_, from, to)| (*from, *to))
        .collect();
    assert_eq!(
        cheap_moves,
        vec![(Some(Zone::Graveyard), Zone::Battlefield)],
        "chosen card must make one direct graveyard→battlefield move, got {cheap_moves:?}"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "pricey should move to hand; zone_moves={zone_moves:?}"
    );
}

/// CR 101.2 + CR 608.2d + Grafdigger's Cage: the Cage withholds the
/// battlefield option, so both targets return to hand and the instead-choice
/// never opens — the withheld card is never offered, never stranded.
#[test]
fn back_for_seconds_blocked_by_grafdiggers_cage() {
    let (mut runner, board) = setup_plus(SetupOptions {
        cage: true,
        ..Default::default()
    });
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    drive_instead_never_opens(&mut runner);

    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Hand,
        "withheld card returns to hand with the rest, never strands in the graveyard"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "unchosen target still returns to hand"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// Bargained, declining the "you may" sends both targets straight to hand.
#[test]
fn back_for_seconds_bargained_decline_returns_both_to_hand() {
    let (mut runner, board) = setup();
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    let mut saw_offer = false;
    let mut submitted = false;
    for _ in 0..30 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(
                    player, P0,
                    "the instead-offer goes to the caster, got {player:?}"
                );
                assert_eq!(
                    source_id, board.spell,
                    "the instead-offer comes from the spell, got {source_id:?}"
                );
                saw_offer = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the instead-choice");
                submitted = true;
            }
            WaitingFor::ChooseFromZoneChoice { .. } => {
                panic!("the battlefield pick must never open after decline")
            }
            other => panic!("unexpected pause when declining instead-choice, got {other:?}"),
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
    }
    assert!(saw_offer, "the bargained instead-offer opened");
    assert!(submitted, "the decline was submitted");
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell settles at priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Hand,
        "declined cheap target returns to hand"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "declined pricey target returns to hand"
    );
}

/// CR 608.2f + CR 603.2c: bargained Back for Seconds is one simultaneous
/// return — the battlefield pick and the hand complement move together, so
/// Tormod sees one graveyard-leaving event and triggers exactly once.
#[test]
fn back_for_seconds_bargained_is_one_simultaneous_return() {
    let (mut runner, board) = setup_plus(SetupOptions {
        tormod: true,
        ..Default::default()
    });
    let tormod = board.tormod.expect("tormod aboard");
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    let max_triggers =
        resolve_with_battlefield_pick_and_trigger_watch(&mut runner, board.cheap, tormod);

    // Reach-guard: both direct moves observed — the singularity assert is
    // vacuous if delivery broke.
    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Battlefield,
        "pick moves to the battlefield"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "complement moves to hand"
    );
    assert_eq!(
        max_triggers, 1,
        "one simultaneous return triggers Tormod exactly once"
    );
    assert_eq!(
        zombie_tokens(&runner),
        1,
        "exactly one Zombie token after the drain"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 614.1a + CR 608.2f: with Containment Priest aboard, the battlefield
/// pick is exiled instead at delivery — inside the same simultaneous group,
/// so Tormod still triggers exactly once.
#[test]
fn back_for_seconds_bargained_with_containment_priest_still_triggers_once() {
    let (mut runner, board) = setup_plus(SetupOptions {
        tormod: true,
        priest: true,
        ..Default::default()
    });
    let tormod = board.tormod.expect("tormod aboard");
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    let max_triggers =
        resolve_with_battlefield_pick_and_trigger_watch(&mut runner, board.cheap, tormod);

    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Exile,
        "Priest exiles the battlefield-bound pick at delivery"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "complement still moves to hand"
    );
    assert_eq!(
        max_triggers, 1,
        "the redirected group still triggers Tormod exactly once"
    );
    assert_eq!(
        zombie_tokens(&runner),
        1,
        "exactly one Zombie token after the drain"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 614.1a: Containment Priest is a delivery-time redirect, not a
/// prohibition — the instead-offer still opens, and the battlefield pick is
/// exiled at delivery while the complement returns to hand.
#[test]
fn back_for_seconds_bargained_with_containment_priest_opens_the_offer_and_exiles() {
    let (mut runner, board) = setup_plus(SetupOptions {
        priest: true,
        ..Default::default()
    });
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    resolve_with_battlefield_pick(&mut runner, board.cheap);

    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Exile,
        "Priest exiles the battlefield-bound pick at delivery"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "complement still moves to hand"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// Cage + only over-cap targets: the MV cap already empties the pool, so the
/// instead-branch declines and both targets return to hand.
#[test]
fn back_for_seconds_cage_with_only_overcap_targets_returns_both_to_hand() {
    let (mut runner, board) = setup_plus(SetupOptions {
        cage: true,
        two_pricey: true,
        ..Default::default()
    });
    // `cheap` is the second MV-5 creature here; both targets are over the cap.
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    drive_instead_never_opens(&mut runner);

    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Hand,
        "first over-cap target returns to hand"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "second over-cap target returns to hand"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}
