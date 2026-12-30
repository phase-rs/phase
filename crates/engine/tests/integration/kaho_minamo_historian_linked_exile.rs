//! Kaho, Minamo Historian — "cards exiled with Kaho" read by an activation of
//! a Kaho that left the battlefield and came back while the activation waited.
//!
//! Oracle:
//!   "When Kaho enters, search your library for up to three instant cards,
//!    exile them, then shuffle.
//!    {X}, {T}: You may cast a spell with mana value X from among cards exiled
//!    with Kaho without paying its mana cost."
//!
//! CR 113.7a: the activation exists independently of its source, so it keeps
//! acting as the Kaho that activated it after that Kaho is blinked.
//! CR 607.2a: its "cards exiled with Kaho" are the cards exiled by that Kaho's
//! linked triggered ability.
//! CR 400.7: the Kaho that returns is a new object; cards its own enters
//! trigger exiles are not linked to the old activation.
//!
//! CR 608.2g: the cast tail offers exactly one card from the activating
//! Kaho's live pile as the activation resolves — the activation's X is
//! frozen into the offer's Cmc leg, so X=0 offers only the MV-0 pile
//! instant (the four rewritten rows below) and X=2 offers only the MV-2
//! one (V14).

use engine::types::game_state::CastPaymentMode;
use std::collections::VecDeque;

use engine::game::game_object::ExileSupplier;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityProvenance, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{ExileLink, ExileLinkKind, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const KAHO_TEXT: &str = "When Kaho enters, search your library for up to three instant cards, \
     exile them, then shuffle.\n{X}, {T}: You may cast a spell with mana value X from among cards \
     exiled with Kaho without paying its mana cost.";

const GHOSTLY_FLICKER: &str = "Exile two target artifacts, creatures, and/or lands you control, \
     then return those cards to the battlefield under your control.";

const GRIPTIDE: &str = "Put target creature on top of its owner's library.";

struct KahoBoard {
    runner: GameRunner,
    kaho: ObjectId,
    land: ObjectId,
    /// The instant already exiled with the original Kaho (its enters trigger).
    pile: ObjectId,
    /// Mana-value-2 instant exiled with the original Kaho: the X=2 pick.
    t1: ObjectId,
    /// Mana-value-3 instant exiled with the original Kaho: excluded by the X
    /// threshold at both X=0 and X=2, so every offer pins two exclusions.
    div3: ObjectId,
    /// Mana-value-0 instants in the library, findable by a re-entry search.
    library_instants: Vec<ObjectId>,
    flickers: Vec<ObjectId>,
    /// A zero-cost Griptide in hand.
    griptide: ObjectId,
}

fn kaho_board(flickers: usize) -> KahoBoard {
    kaho_board_x(flickers, 1)
}

/// Kaho on the battlefield with mana-value-0/2/3 instants already exiled with
/// it (`TrackedBySource`, the links its enters trigger makes), `flickers`
/// zero-cost Ghostly Flickers, a zero-cost Griptide in hand, and `lands`
/// mana-producing Islands (X>0 activations pay {X} by tapping them through
/// the ManaPayment auto-tap loop; the first doubles as Ghostly Flicker's
/// land target).
fn kaho_board_x(flickers: usize, lands: usize) -> KahoBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaho = scenario
        .add_creature_from_oracle(P0, "Kaho, Minamo Historian", 2, 2, KAHO_TEXT)
        .with_subtypes(vec!["Human", "Wizard"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 2,
        })
        .id();
    let mut land_ids = Vec::new();
    for i in 0..lands.max(1) {
        land_ids.push(
            scenario
                .add_land_from_oracle(P0, &format!("Island {i}"), "{T}: Add {U}.")
                .id(),
        );
    }
    let land = land_ids[0];
    let pile = scenario
        .add_spell_to_exile(P0, "Exiled Instant", true)
        .with_mana_cost(ManaCost::zero())
        .id();
    let t1 = scenario
        .add_spell_to_exile(P0, "T1", true)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let div3 = scenario
        .add_spell_to_exile(P0, "Divination", true)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let library_instants = (0..3)
        .map(|i| {
            scenario
                .add_spell_to_library_top(P0, &format!("Library Instant {i}"), true)
                .with_mana_cost(ManaCost::zero())
                .id()
        })
        .collect();
    scenario.add_land_to_library_top(P0, "Library Land");
    let flickers = (0..flickers)
        .map(|i| {
            scenario
                .add_spell_to_hand_from_oracle(
                    P0,
                    &format!("Ghostly Flicker {i}"),
                    true,
                    GHOSTLY_FLICKER,
                )
                .with_mana_cost(ManaCost::zero())
                .id()
        })
        .collect();
    let griptide = scenario
        .add_spell_to_hand_from_oracle(P0, "Griptide", true, GRIPTIDE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    for exiled_id in [pile, t1, div3] {
        runner.state_mut().exile_links.push(ExileLink {
            exiled_id,
            source_id: kaho,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
    }
    KahoBoard {
        runner,
        kaho,
        land,
        pile,
        t1,
        div3,
        library_instants,
        flickers,
        griptide,
    }
}

/// Drive Kaho's activation from the stack to its cast offer and accept it.
/// Returns with the `EffectZoneChoice` current. Panics on any other prompt
/// — no silent prompt is ever skipped.
fn accept_kaho_offer(runner: &mut GameRunner, kaho: ObjectId) {
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("the activation never reached its cast offer");
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(player, P0, "the offer goes to Kaho's controller");
                assert_eq!(source_id, kaho, "the offer comes from Kaho");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the cast");
                // CR 608.2: the resolving activation lives in the resolution
                // carrier while it resolves (never in `state.stack`) — the
                // offer opens mid-resolution.
                assert!(
                    runner
                        .state()
                        .resolving_stack_entry
                        .as_ref()
                        .is_some_and(|entry| matches!(
                            &entry.kind,
                            StackEntryKind::ActivatedAbility { .. }
                        ) && entry.source_id == kaho),
                    "the still-resolving activation holds the carrier at the offer"
                );
                return;
            }
            other => panic!("unexpected prompt while driving Kaho: {other:?}"),
        }
    }
    panic!("the activation never reached its cast offer");
}

/// Assert the picked instant sits alone on the stack with priority current.
/// The still-resolving activation lives in the resolution carrier at the
/// offer (asserted by `accept_kaho_offer`), never in `state.stack` — so the
/// announced pick is the stack's only entry. `_kaho` keeps call sites
/// naming the resolving activation. Textless pile instants take no targets,
/// so the stack is observable immediately after the pick.
fn assert_pick_on_stack(runner: &GameRunner, _kaho: ObjectId, pick: ObjectId) {
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, pick, "the picked spell goes on the stack");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { .. }),
        "the pick is a spell on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the announcement"
    );
}

/// Pass priority until `done` holds, answering each `SearchChoice` with the
/// next pick in `searches` and accepting every optional effect.
fn pass_until(
    runner: &mut GameRunner,
    searches: &mut VecDeque<Vec<ObjectId>>,
    done: impl Fn(&GameState) -> bool,
) {
    for _ in 0..80 {
        if done(runner.state()) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::SearchChoice { .. } => GameAction::SelectCards {
                cards: searches.pop_front().expect("an answer for each search"),
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
                continue;
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("prompt answer accepted");
    }
    panic!("prompt loop did not settle");
}

fn priority_with_stack(len: usize) -> impl Fn(&GameState) -> bool {
    move |state| {
        matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.len() == len
    }
}

/// Activate Kaho's `{X}, {T}` ability with the given X and leave it on the
/// stack. Nonzero X is paid by tapping Islands through the ManaPayment
/// auto-tap loop.
fn activate_kaho(runner: &mut GameRunner, kaho: ObjectId, x: u32) {
    let ability_index = runner.state().objects[&kaho]
        .abilities
        .iter()
        .position(|def| matches!(&*def.effect, Effect::CastFromZone { .. }))
        .expect("Kaho has a cast-from-exile activated ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: kaho,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Kaho");
    runner
        .act(GameAction::ChooseX { value: x })
        .expect("announce X");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("finish paying {X}");
    }
    assert!(
        priority_with_stack(1)(runner.state()),
        "the activation waits on the stack; waiting_for = {}",
        runner.waiting_for_kind()
    );
}

/// With the activation waiting, cast a Ghostly Flicker on Kaho and the land
/// and resolve it; the returned Kaho's search takes `pick`.
fn flicker_kaho(board: &mut KahoBoard, flicker: ObjectId, pick: Vec<ObjectId>) {
    board
        .runner
        .cast(flicker)
        .target_objects(&[board.kaho, board.land])
        .commit();
    pass_until(
        &mut board.runner,
        &mut VecDeque::from([pick]),
        priority_with_stack(1),
    );
    assert_eq!(
        board.runner.state().objects[&flicker].zone,
        Zone::Graveyard,
        "the flicker resolved"
    );
}

fn has_live_link(state: &GameState, kaho: ObjectId) -> bool {
    state.exile_links.iter().any(|link| link.source_id == kaho)
}

/// CR 113.7a + CR 607.2a: an activation of Kaho, resolving after Kaho was
/// blinked in response, still casts from the cards that Kaho exiled.
#[test]
fn flickered_kaho_activation_still_casts_from_its_own_exile() {
    let mut board = kaho_board(1);
    let kaho = board.kaho;
    let incarnation_before = board.runner.state().objects[&kaho].incarnation;
    activate_kaho(&mut board.runner, kaho, 0);
    let flicker = board.flickers[0];
    flicker_kaho(&mut board, flicker, vec![]);

    let state = board.runner.state();
    assert_ne!(
        state.objects[&kaho].incarnation, incarnation_before,
        "Kaho came back as a new object"
    );
    assert!(
        state.linked_exile_lki.contains_key(&kaho),
        "the departure recorded Kaho's linked exiles"
    );
    assert!(
        !has_live_link(state, kaho),
        "re-entry pruned the live link, so only the departure record can answer"
    );

    // X=0 reach-guard: the offer is exactly the MV-0 pile instant — the
    // old activation reads the pile of the Kaho that activated it.
    accept_kaho_offer(&mut board.runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(
        cards,
        vec![board.pile],
        "X=0 offer == exactly {{MV-0 instant}}"
    );
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.pile],
        })
        .expect("pick the pile instant");
    assert_pick_on_stack(&board.runner, kaho, board.pile);

    board.runner.advance_until_stack_empty();
    assert!(
        board.runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        board.runner.state().objects[&board.pile].zone,
        Zone::Graveyard,
        "the picked instant resolved"
    );
    for id in [board.t1, board.div3] {
        assert_eq!(
            board.runner.state().objects[&id].zone,
            Zone::Exile,
            "the unpicked pile stays exiled"
        );
        assert!(
            board.runner.state().objects[&id]
                .casting_permissions
                .is_empty(),
            "the offer writes no lingering grants"
        );
    }
}

/// CR 113.7a + CR 607.2a + CR 400.7: Kaho blinked once while its activation
/// waits, and the returned Kaho's enters trigger exiles a new instant. That
/// instant is exiled with the returned Kaho, a new object, so the activation
/// still casts only from the activating Kaho's pile.
#[test]
fn kaho_activation_ignores_the_returned_kahos_new_exile() {
    let mut board = kaho_board(1);
    let kaho = board.kaho;
    let new_exile = board.library_instants[0];
    activate_kaho(&mut board.runner, kaho, 0);
    let flicker = board.flickers[0];
    flicker_kaho(&mut board, flicker, vec![new_exile]);

    let state = board.runner.state();
    assert_eq!(
        state.objects[&new_exile].zone,
        Zone::Exile,
        "the returned Kaho's enters trigger exiled the new instant"
    );
    assert!(
        state
            .exile_links
            .iter()
            .any(|link| link.exiled_id == new_exile
                && link.source_id == kaho
                && link.kind == ExileLinkKind::TrackedBySource),
        "the new instant is a live link of the returned Kaho"
    );

    // X=0 reach-guard: the offer is exactly the activating Kaho's MV-0
    // pile instant — the returned Kaho's exile is not exiled with it.
    accept_kaho_offer(&mut board.runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(
        cards,
        vec![board.pile],
        "X=0 offer == exactly {{MV-0 instant}}"
    );
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.pile],
        })
        .expect("pick the pile instant");
    assert_pick_on_stack(&board.runner, kaho, board.pile);

    board.runner.advance_until_stack_empty();
    assert!(
        board.runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        board.runner.state().objects[&board.pile].zone,
        Zone::Graveyard,
        "the picked instant resolved"
    );
    for id in [board.t1, board.div3, new_exile] {
        assert_eq!(
            board.runner.state().objects[&id].zone,
            Zone::Exile,
            "the unoffered cards stay exiled"
        );
        assert!(
            board.runner.state().objects[&id]
                .casting_permissions
                .is_empty(),
            "the offer writes no lingering grants"
        );
    }
}

/// CR 113.7a + CR 607.2a + CR 400.7: Kaho blinked twice while its activation
/// waits. The first return exiles a new instant; the second return exiles
/// nothing. The activation still reads only the first Kaho's pile.
#[test]
fn second_blink_does_not_hide_the_first_kahos_exile() {
    let mut board = kaho_board(2);
    let kaho = board.kaho;
    let new_exile = board.library_instants[0];
    activate_kaho(&mut board.runner, kaho, 0);

    let first = board.flickers[0];
    flicker_kaho(&mut board, first, vec![new_exile]);
    let incarnation_after_first = board.runner.state().objects[&kaho].incarnation;
    assert_eq!(
        board.runner.state().objects[&new_exile].zone,
        Zone::Exile,
        "the returned Kaho's enters trigger exiled the new instant"
    );

    let second = board.flickers[1];
    flicker_kaho(&mut board, second, vec![]);
    let state = board.runner.state();
    assert!(
        state.objects[&kaho].incarnation > incarnation_after_first,
        "Kaho came back a second time"
    );
    assert_eq!(state.objects[&new_exile].zone, Zone::Exile);
    assert!(
        !has_live_link(state, kaho),
        "no live link remains, so only the departure records can answer"
    );

    // X=0 reach-guard: the offer is exactly the first Kaho's MV-0 pile
    // instant — an instant a later Kaho exiled is not exiled with it.
    accept_kaho_offer(&mut board.runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(
        cards,
        vec![board.pile],
        "X=0 offer == exactly {{MV-0 instant}}"
    );
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.pile],
        })
        .expect("pick the pile instant");
    assert_pick_on_stack(&board.runner, kaho, board.pile);

    board.runner.advance_until_stack_empty();
    assert!(
        board.runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        board.runner.state().objects[&board.pile].zone,
        Zone::Graveyard,
        "the picked instant resolved"
    );
    for id in [board.t1, board.div3, new_exile] {
        assert_eq!(
            board.runner.state().objects[&id].zone,
            Zone::Exile,
            "the unoffered cards stay exiled"
        );
        assert!(
            board.runner.state().objects[&id]
                .casting_permissions
                .is_empty(),
            "the offer writes no lingering grants"
        );
    }
}

/// CR 113.7a + CR 607.2a: Kaho put on top of its owner's library while its
/// activation waits. The activation still casts from the cards that Kaho
/// exiled.
#[test]
fn kaho_put_into_its_library_in_response_still_casts_from_its_exile() {
    let mut board = kaho_board(0);
    let kaho = board.kaho;
    activate_kaho(&mut board.runner, kaho, 0);
    board
        .runner
        .cast(board.griptide)
        .target_objects(&[kaho])
        .commit();
    pass_until(
        &mut board.runner,
        &mut VecDeque::new(),
        priority_with_stack(1),
    );

    let state = board.runner.state();
    assert_eq!(
        state.objects[&board.griptide].zone,
        Zone::Graveyard,
        "Griptide resolved"
    );
    assert_eq!(
        state.library_of(P0).front(),
        Some(&kaho),
        "Kaho is on top of its owner's library"
    );
    assert!(
        !has_live_link(state, kaho),
        "leaving the battlefield pruned the live link"
    );

    // X=0 reach-guard: the offer is exactly the MV-0 pile instant — the
    // activation reads the pile of the Kaho that activated it.
    accept_kaho_offer(&mut board.runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(
        cards,
        vec![board.pile],
        "X=0 offer == exactly {{MV-0 instant}}"
    );
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.pile],
        })
        .expect("pick the pile instant");
    assert_pick_on_stack(&board.runner, kaho, board.pile);

    board.runner.advance_until_stack_empty();
    assert!(
        board.runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        board.runner.state().objects[&board.pile].zone,
        Zone::Graveyard,
        "the picked instant resolved"
    );
    for id in [board.t1, board.div3] {
        assert_eq!(
            board.runner.state().objects[&id].zone,
            Zone::Exile,
            "the unpicked pile stays exiled"
        );
        assert!(
            board.runner.state().objects[&id]
                .casting_permissions
                .is_empty(),
            "the offer writes no lingering grants"
        );
    }
}

/// V14: X=2 binds the offer to MV 2. The activation pays {2} by tapping the
/// two Islands, then offers exactly {T1} — the X=0 rows' pick (the MV-0 pile
/// instant) and Divination (MV 3) are both excluded, proving the freeze binds
/// the activation's X rather than a default.
#[test]
fn kaho_x_two_offers_only_mv_two() {
    let mut board = kaho_board_x(0, 2);
    let kaho = board.kaho;
    activate_kaho(&mut board.runner, kaho, 2);

    // Setup guard: {2} left the two Islands tapped (Kaho herself taps for
    // the {T}, so count lands only).
    let tapped_lands = board
        .runner
        .state()
        .objects
        .values()
        .filter(|obj| {
            obj.zone == Zone::Battlefield
                && obj.tapped
                && obj.card_types.core_types.contains(&CoreType::Land)
        })
        .count();
    assert_eq!(tapped_lands, 2, "the {{2}} tapped both Islands");

    // The X=2 offer: exactly the MV-2 pile instant.
    accept_kaho_offer(&mut board.runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![board.t1], "X=2 offer == exactly {{MV-2 T1}}");
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.t1],
        })
        .expect("pick T1");
    assert_pick_on_stack(&board.runner, kaho, board.t1);

    board.runner.advance_until_stack_empty();
    assert!(
        board.runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        board.runner.state().objects[&board.t1].zone,
        Zone::Graveyard,
        "the picked T1 resolved"
    );
    for id in [board.pile, board.div3] {
        assert_eq!(
            board.runner.state().objects[&id].zone,
            Zone::Exile,
            "the unoffered pile stays exiled"
        );
        assert!(
            board.runner.state().objects[&id]
                .casting_permissions
                .is_empty(),
            "the offer writes no lingering grants"
        );
    }
}

/// V14 (blink row): the activation pays {2}, Kaho is blinked in response,
/// and the offer still reads only the activating Kaho's own pile — exactly
/// {T1} via the departure record, with the returned Kaho's new exile (an
/// MV-0 library instant) unoffered.
#[test]
fn kaho_x_two_blink_still_offers_own_pile() {
    let mut board = kaho_board_x(1, 2);
    let kaho = board.kaho;
    let new_exile = board.library_instants[0];
    activate_kaho(&mut board.runner, kaho, 2);
    let flicker = board.flickers[0];
    flicker_kaho(&mut board, flicker, vec![new_exile]);
    assert_eq!(
        board.runner.state().objects[&new_exile].zone,
        Zone::Exile,
        "the returned Kaho's enters trigger exiled the new instant"
    );

    // The X=2 offer: exactly the activating Kaho's MV-2 pile instant.
    accept_kaho_offer(&mut board.runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![board.t1], "X=2 offer == exactly {{MV-2 T1}}");
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.t1],
        })
        .expect("pick T1");
    assert_pick_on_stack(&board.runner, kaho, board.t1);

    board.runner.advance_until_stack_empty();
    assert!(
        board.runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        board.runner.state().objects[&board.t1].zone,
        Zone::Graveyard,
        "the picked T1 resolved"
    );
    for id in [board.pile, board.div3, new_exile] {
        assert_eq!(
            board.runner.state().objects[&id].zone,
            Zone::Exile,
            "the unoffered cards stay exiled"
        );
        assert!(
            board.runner.state().objects[&id]
                .casting_permissions
                .is_empty(),
            "the offer writes no lingering grants"
        );
    }
}

/// A `kaho_board_x(0, 2)` board with the real split card linked: half
/// names seed split cards ("Fire" wheels in Fire // Ice). The islands are
/// kept so a half can target one.
struct KahoFireIceBoard {
    runner: GameRunner,
    kaho: ObjectId,
    fire_ice: ObjectId,
    t1: ObjectId,
    div3: ObjectId,
    islands: Vec<ObjectId>,
}

fn kaho_fire_ice_board(db: &'static engine::database::CardDatabase) -> KahoFireIceBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaho = scenario
        .add_creature_from_oracle(P0, "Kaho, Minamo Historian", 2, 2, KAHO_TEXT)
        .with_subtypes(vec!["Human", "Wizard"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 2,
        })
        .id();
    let mut islands = Vec::new();
    for i in 0..2 {
        islands.push(
            scenario
                .add_land_from_oracle(P0, &format!("Island {i}"), "{T}: Add {U}.")
                .id(),
        );
    }
    let fire_ice = scenario.add_real_card(P0, "Fire", Zone::Exile, db);
    let t1 = scenario
        .add_spell_to_exile(P0, "T1", true)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let div3 = scenario
        .add_spell_to_exile(P0, "Divination", true)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for exiled_id in [fire_ice, t1, div3] {
        runner.state_mut().exile_links.push(ExileLink {
            exiled_id,
            source_id: kaho,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
    }

    // Setup guard: all three live-linked to Kaho.
    assert_eq!(
        runner
            .state()
            .exile_links
            .iter()
            .filter(|link| link.source_id == kaho)
            .count(),
        3,
        "Fire // Ice + T1 + Divination link to Kaho"
    );
    KahoFireIceBoard {
        runner,
        kaho,
        fire_ice,
        t1,
        div3,
        islands,
    }
}

/// F4 (Closes-when, Kaho leg): CR 709.3a — the MV-X legs are judged per
/// spell face. A linked Fire // Ice (whole-card MV 4; halves MV 2/2) is
/// offered at X=2 alongside the synthetic MV-2 instant T1, while the
/// MV-3 instant stays excluded. Picking T1 (target-free) proves the
/// offer functions; the split card stays exiled and grantless.
#[test]
fn kaho_x_two_offers_fire_ice_off_its_halves() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let KahoFireIceBoard {
        mut runner,
        kaho,
        fire_ice,
        t1,
        div3,
        ..
    } = kaho_fire_ice_board(db);

    // The X=2 offer: the split card (via its MV-2 halves) + T1; the MV-3
    // instant stays excluded.
    activate_kaho(&mut runner, kaho, 2);
    accept_kaho_offer(&mut runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "X=2 offer == exactly two cards");
    assert!(
        cards.contains(&fire_ice) && cards.contains(&t1),
        "X=2 offer == exactly {{Fire // Ice, T1}}, got {cards:?}"
    );

    // Pick T1 (target-free): [T1] on the stack with priority.
    runner
        .act(GameAction::SelectCards { cards: vec![t1] })
        .expect("pick T1");
    assert_pick_on_stack(&runner, kaho, t1);

    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.state().objects[&t1].zone,
        Zone::Graveyard,
        "the picked T1 resolved"
    );
    for id in [fire_ice, div3] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "the unpicked pile stays exiled"
        );
        assert!(
            runner.state().objects[&id].casting_permissions.is_empty(),
            "the offer writes no lingering grants"
        );
    }
}

/// F4 (two-face live election): picking the offered Fire // Ice reaches the
/// modal face choice (both halves MV 2); electing Ice, targeting an Island,
/// and putting the Ice spell on the stack proves the elected half's MV
/// reads per-face on the live path too (`selected_resolution_spell_face_is_allowed`).
#[test]
fn kaho_x_two_casts_ice_off_the_offered_split() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let KahoFireIceBoard {
        mut runner,
        kaho,
        fire_ice,
        islands,
        ..
    } = kaho_fire_ice_board(db);

    activate_kaho(&mut runner, kaho, 2);
    accept_kaho_offer(&mut runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        cards.contains(&fire_ice),
        "Fire // Ice is offered, got {cards:?}"
    );

    // Pick the split card: both halves legal → the modal face choice.
    runner
        .act(GameAction::SelectCards {
            cards: vec![fire_ice],
        })
        .expect("pick Fire // Ice");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { object_id, .. } if object_id == fire_ice
        ),
        "both halves legal → face choice, got {:?}",
        runner.state().waiting_for
    );

    // Elect Ice (back), tap an Island: the Ice spell goes on the stack.
    runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .expect("elect Ice");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Ice needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(islands[0])],
        })
        .expect("tap an Island");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, fire_ice, "the Ice half goes on the stack");
}

// --- F3 (round 2): the Cauldron-grant setup (B33 file-local copies of the
// `assimilate_linked_ability_pair.rs` model: oracle consts + drivers). ---

const KAHO_F3_PALEONTOLOGIST: &str = "{T}: Add one mana of any color.\n\
     {2}: Exile target card from a graveyard.\n\
     You may cast Dinosaur creature spells from among cards you own exiled with this creature. \
     If you cast a spell this way, that creature enters with a finality counter on it. (If a \
     creature with a finality counter on it would die, exile it instead.)";

const KAHO_F3_CAULDRON: &str =
    "You may spend mana as though it were mana of any color to activate abilities of creatures \
     you control.\n\
     Creatures you control with +1/+1 counters on them have all activated abilities of all \
     creature cards exiled with Agatha's Soul Cauldron.\n\
     {T}: Exile target card from a graveyard. When a creature card is exiled this way, put a \
     +1/+1 counter on target creature you control.";

/// Activate `source`'s ability at `index`, answering a target prompt with
/// `target`, and leave it on the stack (it has not resolved).
fn kaho_f3_activate_on_stack(
    runner: &mut GameRunner,
    source: ObjectId,
    index: usize,
    target: ObjectId,
) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: Default::default(),
        })
        .expect("activation is accepted");
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("target choice");
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("unexpected prompt while activating: {other:?}"),
        }
    }
    panic!("activation did not reach priority");
}

/// Both players pass until the original top entry leaves the stack.
fn kaho_f3_resolve_one(runner: &mut GameRunner) {
    let top_id = runner.state().stack.back().expect("a stack entry").id;
    for _ in 0..6 {
        if !runner.state().stack.iter().any(|entry| entry.id == top_id) {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("the top stack object did not resolve");
}

fn kaho_f3_is_exile(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ChangeZone {
            destination: Zone::Exile,
            ..
        }
    )
}

/// F3 (Closes-when, round 2): CR 607.2a — Kaho's ACTIVATED fallback reads
/// the pile of her printed pair, not the raw ledger. The real, cast Kaho
/// exiles her own Shock via her enters trigger; Agatha's Soul Cauldron
/// then grants Intrepid Paleontologist's "{2}: Exile target card from a
/// graveyard" to Kaho, and the granted activation exiles Bolt from P1's
/// graveyard (supplier `Granted`). Activating Kaho for X=1 offers exactly
/// {Shock} — never the granted Bolt, though Bolt is an otherwise-castable
/// MV-1 instant. Picking Shock proves the offer functions.
#[test]
fn kaho_activation_does_not_offer_a_granted_ability_exile() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaho = scenario.add_real_card(P0, "Kaho, Minamo Historian", Zone::Hand, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let granted_bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Graveyard, db);
    let paleontologist = scenario
        .add_creature_to_graveyard(P0, "Intrepid Paleontologist", 2, 2)
        .with_subtypes(vec!["Human", "Druid"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .from_oracle_text(KAHO_F3_PALEONTOLOGIST)
        .id();
    let cauldron = scenario
        .add_artifact_from_oracle(P0, "Agatha's Soul Cauldron", KAHO_F3_CAULDRON)
        .as_legendary()
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 2,
        })
        .id();
    scenario.add_land_from_oracle(P0, "F3 Island", "{T}: Add {U}.");
    // Kaho {2}{U}{U} + the granted {2} activation; the {X} taps the Island.
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .to_vec(),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Cast Kaho: her enters trigger searches the library and exiles Shock.
    runner.cast(kaho).commit();
    pass_until(
        &mut runner,
        &mut VecDeque::from([vec![shock]]),
        priority_with_stack(0),
    );
    assert_eq!(
        runner.state().objects[&kaho].zone,
        Zone::Battlefield,
        "Kaho resolved"
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Exile,
        "her own enters trigger exiled Shock"
    );
    assert!(
        runner.state().exile_links.iter().any(|link| {
            link.exiled_id == shock
                && link.source_id == kaho
                && !matches!(link.supplier, Some(ExileSupplier::Granted))
        }),
        "her own exile links under her printed pair: {:?}",
        runner.state().exile_links
    );

    // The Cauldron exiles the donor, then the reflexive trigger grants the
    // counter (and the exile ability) to Kaho.
    let cauldron_exile = runner.state().objects[&cauldron]
        .abilities
        .iter()
        .position(|def| kaho_f3_is_exile(&def.effect))
        .expect("the Cauldron has an exile ability");
    kaho_f3_activate_on_stack(&mut runner, cauldron, cauldron_exile, paleontologist);
    kaho_f3_resolve_one(&mut runner);
    assert_eq!(
        runner.state().objects[&paleontologist].zone,
        Zone::Exile,
        "the donor is exiled with the Cauldron"
    );
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "Cauldron's reflexive trigger must ask for a creature: {:?}",
            runner.state().waiting_for
        );
    };
    let offered = &target_slots[selection.current_slot].legal_targets;
    assert!(offered.contains(&TargetRef::Object(kaho)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(kaho)),
        })
        .expect("target Kaho with the reflexive trigger");
    kaho_f3_resolve_one(&mut runner);
    let granted_index = (0..runner.state().objects[&kaho].abilities.len())
        .find(|&i| {
            let obj = &runner.state().objects[&kaho];
            kaho_f3_is_exile(&obj.abilities[i].effect)
                && obj.activated_ability_provenance(i) == AbilityProvenance::Granted
        })
        .expect("Kaho carries the granted exile ability");

    // The granted activation exiles Bolt: same ledger, foreign supplier.
    kaho_f3_activate_on_stack(&mut runner, kaho, granted_index, granted_bolt);
    kaho_f3_resolve_one(&mut runner);
    assert_eq!(
        runner.state().objects[&granted_bolt].zone,
        Zone::Exile,
        "the granted activation exiled Bolt"
    );
    let supplier = runner
        .state()
        .exile_links
        .iter()
        .find(|link| link.exiled_id == granted_bolt && link.source_id == kaho)
        .expect("the granted exile links under Kaho")
        .supplier;
    assert!(
        matches!(supplier, Some(ExileSupplier::Granted)),
        "the granted exile carries the Granted supplier, got {supplier:?}"
    );

    // Activate Kaho for X=1: the offer names her own Shock, never the
    // granted Bolt.
    runner
        .state_mut()
        .objects
        .get_mut(&kaho)
        .unwrap()
        .summoning_sick = false;
    activate_kaho(&mut runner, kaho, 1);
    accept_kaho_offer(&mut runner, kaho);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![shock], "X=1 offer == exactly {{Shock}}");

    // The offer functions: pick Shock, target P1.
    runner
        .act(GameAction::SelectCards { cards: vec![shock] })
        .expect("pick Shock");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Shock needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert_pick_on_stack(&runner, kaho, shock);

    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Graveyard,
        "the picked Shock resolved"
    );
    assert_eq!(
        runner.state().objects[&granted_bolt].zone,
        Zone::Exile,
        "the granted Bolt stays exiled"
    );
    assert!(
        runner.state().objects[&granted_bolt]
            .casting_permissions
            .is_empty(),
        "the offer writes no grants on the unoffered Bolt"
    );
}

/// F3 (round 3): CR 607.5 — Agatha's Soul Cauldron exiles Kaho and puts a
/// +1/+1 counter on Jeleva, whose own ETB previously exiled Lightning Bolt
/// (MV 1). Activating the *granted* Kaho `{X}, {T}` ability on Jeleva for X=1
/// must NOT offer Jeleva's Bolt (foreign grants are linked to nothing).
#[test]
fn granted_kaho_activation_excludes_jelevas_exile() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jeleva = scenario.add_real_card(P0, "Jeleva, Nephalia's Scourge", Zone::Hand, db);
    let kaho = scenario.add_real_card(P0, "Kaho, Minamo Historian", Zone::Graveyard, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    for i in 0..4 {
        scenario.add_land_to_library_top(P0, &format!("F3r3 P0 Fill {i}"));
    }
    for i in 0..4 {
        scenario.add_land_to_library_top(P1, &format!("F3r3 P1 Fill {i}"));
    }
    let cauldron = scenario
        .add_artifact_from_oracle(P0, "Agatha's Soul Cauldron", KAHO_F3_CAULDRON)
        .as_legendary()
        .id();
    scenario.add_land_from_oracle(P0, "F3r3 Island", "{T}: Add {U}.");
    // {1}{U}{B}{R} to cast Jeleva so X=4 exiles Bolt.
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Put Bolt on top of P0's library so Jeleva's ETB exiles it.
    {
        let lib = &mut runner.state_mut().players[0].library;
        lib.retain(|id| *id != bolt);
        lib.push_front(bolt);
    }
    runner.cast(jeleva).commit();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty()
                    && runner.state().objects[&jeleva].zone == Zone::Battlefield
                {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt resolving Jeleva: {other:?}"),
        }
    }
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(
        runner
            .state()
            .exile_links
            .iter()
            .any(|link| link.exiled_id == bolt && link.source_id == jeleva),
        "Bolt is linked to Jeleva"
    );

    // Cauldron exiles Kaho and puts a +1/+1 counter on Jeleva, granting Kaho's
    // `{X}, {T}` cast-from-exile activation to Jeleva.
    let cauldron_exile = runner.state().objects[&cauldron]
        .abilities
        .iter()
        .position(|def| kaho_f3_is_exile(&def.effect))
        .expect("Cauldron has an exile ability");
    kaho_f3_activate_on_stack(&mut runner, cauldron, cauldron_exile, kaho);
    kaho_f3_resolve_one(&mut runner);
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Cauldron reflexive trigger, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(target_slots[selection.current_slot]
        .legal_targets
        .contains(&TargetRef::Object(jeleva)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(jeleva)),
        })
        .expect("target Jeleva");
    kaho_f3_resolve_one(&mut runner);

    let granted_kaho_idx = (0..runner.state().objects[&jeleva].abilities.len())
        .find(|&i| {
            let obj = &runner.state().objects[&jeleva];
            obj.activated_ability_provenance(i) == AbilityProvenance::Granted
                && matches!(&*obj.abilities[i].effect, Effect::CastFromZone { .. })
        })
        .expect("Jeleva gained Kaho's CastFromZone activation");

    // Activate the granted Kaho ability for X=1: must NOT offer Jeleva's Bolt.
    runner
        .state_mut()
        .objects
        .get_mut(&jeleva)
        .unwrap()
        .summoning_sick = false;
    runner
        .act(GameAction::ActivateAbility {
            source_id: jeleva,
            ability_index: granted_kaho_idx,
            payment_mode: Default::default(),
        })
        .expect("activate granted Kaho ability");
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                runner
                    .act(GameAction::ChooseX { value: 1 })
                    .expect("choose X=1");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("tap Island for X=1");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                panic!("granted Kaho activation must NOT offer Jeleva's Bolt");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                panic!("granted Kaho activation must NOT offer Jeleva's Bolt, got {cards:?}");
            }
            other => panic!("unexpected prompt resolving granted Kaho ability: {other:?}"),
        }
    }
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(runner.state().objects[&bolt].casting_permissions.is_empty());
}
