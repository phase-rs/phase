//! Random-bottom cleanup of a resolution-local exile batch: the exile-until
//! loop form and the exile-top + free-cast window form.

use std::collections::BTreeSet;

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastOfferKind, ExileLinkKind, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const GRIMA: &str = "Gríma can't be blocked.\nWhenever Gríma deals combat damage to a player, that player exiles cards from the top of their library until they exile an instant or sorcery card. You may cast that card without paying its mana cost. Then that player puts the exiled cards that weren't cast this way on the bottom of their library in a random order.";

fn scenario(players: u8, seed: u64) -> GameScenario {
    let mut board = GameScenario::new_n_player(players, seed);
    board.at_phase(Phase::PreCombatMain);
    board
}

fn land(board: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    board.add_land_to_library_top(player, name).id()
}

fn same_cards(actual: &[ObjectId], expected: &[ObjectId], context: &str) {
    let mut actual = actual.to_vec();
    let mut expected = expected.to_vec();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "{context}");
}

fn open_optional(runner: &mut GameRunner) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("open the optional cast window");
    }
}

fn cast_offer(runner: &GameRunner, expected: &[ObjectId]) {
    let candidates = match &runner.state().waiting_for {
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        }
        | WaitingFor::EffectZoneChoice {
            player: P0,
            cards: candidates,
            zone: Zone::Exile | Zone::Graveyard,
            ..
        } => candidates,
        other => panic!(
            "expected an immediate free-cast offer for {expected:?}, got {}",
            other.variant_name()
        ),
    };
    same_cards(
        candidates,
        expected,
        "the immediate offer must contain exactly the eligible cards in this batch",
    );
}

fn select(runner: &mut GameRunner, cards: Vec<ObjectId>) {
    runner
        .act(GameAction::SelectCards { cards })
        .expect("select the resolution cards");
}

fn choose_cast(runner: &mut GameRunner, selection: Option<ObjectId>) {
    match runner.state().waiting_for {
        WaitingFor::EffectZoneChoice { .. } => select(runner, selection.into_iter().collect()),
        _ => {
            runner
                .act(GameAction::FreeCastWindowChoice { selection })
                .expect("answer the free-cast offer");
        }
    }
}

fn assert_priority(runner: &GameRunner, stack_size: usize) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority after the chain, got {}",
        runner.state().waiting_for.variant_name()
    );
    assert_eq!(
        runner.state().stack.len(),
        stack_size,
        "unexpected number of spells left on the stack"
    );
}

fn assert_bottom(
    runner: &GameRunner,
    owner: PlayerId,
    prefix: &[ObjectId],
    bottom: &[ObjectId],
) -> Vec<ObjectId> {
    let library: Vec<_> = runner.state().players[owner.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    assert!(
        library.starts_with(prefix),
        "unseen cards must stay on top: {library:?}, expected prefix {prefix:?}"
    );
    same_cards(
        &library[prefix.len()..],
        bottom,
        "exactly the unchosen cards must reach this library's bottom",
    );
    library[prefix.len()..].to_vec()
}

enum GrimaHit {
    Accept,
    Decline,
    Uncastable,
    Exhausted,
    EmptyLibrary,
}

const PROWLER: &str = "Vigilance
Whenever this creature enters or attacks, exile a card from a graveyard.
Spells you cast cost {1} less to cast for each card type they share with cards exiled with this creature.";
const POLYMORPH: &str =
    "Target artifact or creature becomes a copy of another target artifact or creature.";

fn add_true_polymorph(board: &mut GameScenario) -> ObjectId {
    board
        .add_spell_to_hand_from_oracle(P0, "True Polymorph", true, POLYMORPH)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .id()
}

fn copy_attacker_with_older_exile(
    runner: &mut GameRunner,
    attacker: ObjectId,
    donor: ObjectId,
    polymorph: ObjectId,
    stale: ObjectId,
    name: &str,
) {
    assert!(runner
        .state()
        .exile_links
        .iter()
        .any(|link| link.source_id == attacker
            && link.exiled_id == stale
            && link.kind == ExileLinkKind::TrackedBySource));
    // CR 707.2: copying changes the attacker's abilities without moving
    // it to another zone or clearing the older exile entry.
    let incarnation = runner.state().objects[&attacker].incarnation;
    runner
        .cast(polymorph)
        .target_objects(&[attacker, donor])
        .resolve();
    assert_eq!(runner.state().objects[&attacker].name, name);
    assert_eq!(runner.state().objects[&attacker].incarnation, incarnation);
    assert!(runner
        .state()
        .exile_links
        .iter()
        .any(|link| link.source_id == attacker
            && link.exiled_id == stale
            && link.kind == ExileLinkKind::TrackedBySource));
}

fn combat_damage_cleanup(branch: GrimaHit, name: &str, oracle: &str, power: i32, toughness: i32) {
    let mut orders = BTreeSet::new();
    for seed in [4, 19, 42, 93, 101, 109, 211, 495] {
        let mut board = scenario(2, seed);
        let attacker = board
            .add_creature_from_oracle(P0, "Cemetery Prowler", 3, 4, PROWLER)
            .id();
        let copy_of = board
            .add_creature_from_oracle(P1, name, power, toughness, oracle)
            .id();
        let stale = board.add_land_to_graveyard(P1, "Forest").id();
        let polymorph = add_true_polymorph(&mut board);
        for _ in 0..6 {
            board.add_basic_land(P0, ManaColor::Blue);
        }
        let mut prefix = Vec::new();
        let hit = if matches!(branch, GrimaHit::Exhausted | GrimaHit::EmptyLibrary) {
            None
        } else {
            prefix.push(
                board
                    .add_spell_to_library_top(P1, "Consider", true)
                    .with_mana_cost(ManaCost::Cost {
                        generic: 0,
                        shards: vec![ManaCostShard::Blue],
                    })
                    .from_oracle_text("Surveil 1. Draw a card.")
                    .id(),
            );
            Some(if matches!(branch, GrimaHit::Uncastable) {
                board
                    .add_spell_to_library_top(P1, "Smelt", true)
                    .with_mana_cost(ManaCost::Cost {
                        generic: 0,
                        shards: vec![ManaCostShard::Red],
                    })
                    .from_oracle_text("Destroy target artifact.")
                    .id()
            } else {
                board
                    .add_spell_to_library_top(P1, "Revitalize", true)
                    .with_mana_cost(ManaCost::Cost {
                        generic: 1,
                        shards: vec![ManaCostShard::White],
                    })
                    .from_oracle_text("You gain 3 life. Draw a card.")
                    .id()
            })
        };
        let mut rest: Vec<_> = if matches!(branch, GrimaHit::EmptyLibrary) {
            Vec::new()
        } else {
            ["Plains", "Swamp", "Mountain"]
                .into_iter()
                .map(|name| land(&mut board, P1, name))
                .collect()
        };
        let mut runner = board.build();
        let life_before = runner.life(P1);
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
            .expect("Cemetery Prowler attacks P1");
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&stale].zone, Zone::Exile);
        copy_attacker_with_older_exile(&mut runner, attacker, copy_of, polymorph, stale, name);
        runner.advance_to_phase(Phase::DeclareBlockers);
        let mut damage = runner.combat_damage();
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            runner.declare_blockers(&[]).expect("no blockers");
            damage = runner.combat_damage();
        }
        assert_eq!(
            runner.life(P1),
            life_before - power,
            "the copy must deal combat damage to P1"
        );
        match branch {
            GrimaHit::Accept => {
                let hit = hit.expect("castable fixture");
                open_optional(&mut runner);
                if matches!(
                    runner.state().waiting_for,
                    WaitingFor::CastOffer { .. } | WaitingFor::EffectZoneChoice { .. }
                ) {
                    cast_offer(&runner, &[hit]);
                    choose_cast(&mut runner, Some(hit));
                }
                assert_eq!(
                    runner.state().objects[&hit].zone,
                    Zone::Stack,
                    "the hit stays on the stack through cleanup"
                );
            }
            GrimaHit::Decline => {
                let hit = hit.expect("castable fixture");
                if matches!(
                    runner.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P0, .. }
                ) {
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: false })
                        .expect("decline Gríma's hit");
                } else {
                    cast_offer(&runner, &[hit]);
                    choose_cast(&mut runner, None);
                }
                rest.push(hit);
            }
            GrimaHit::Uncastable => {
                open_optional(&mut runner);
                rest.push(hit.expect("uncastable fixture"));
            }
            GrimaHit::Exhausted => open_optional(&mut runner),
            GrimaHit::EmptyLibrary => {
                assert!(
                    damage.events().iter().any(|event| matches!(
                        event,
                        GameEvent::EffectResolved {
                            kind: EffectKind::ExileFromTopUntil,
                            source_id,
                            ..
                        } if *source_id == attacker
                    )),
                    "the empty-library trigger must resolve"
                );
            }
        }
        assert_priority(&runner, usize::from(matches!(branch, GrimaHit::Accept)));
        // CR 608.2c: the damaged player bottoms only cards exiled by this resolution.
        assert_eq!(
            runner.state().objects[&stale].zone,
            Zone::Exile,
            "an earlier same-source card must stay exiled"
        );
        orders.insert(assert_bottom(&runner, P1, &prefix, &rest));
    }
    if !matches!(branch, GrimaHit::EmptyLibrary) {
        assert!(
            orders.len() > 1,
            "bottom placement must vary across deterministic seeds"
        );
    }
}

#[test]
fn grima_accepts_and_bottoms_only_uncast_cards() {
    combat_damage_cleanup(GrimaHit::Accept, "Gríma, Saruman's Footman", GRIMA, 1, 4);
}

#[test]
fn grima_declines_and_bottoms_including_the_hit() {
    combat_damage_cleanup(GrimaHit::Decline, "Gríma, Saruman's Footman", GRIMA, 1, 4);
}

#[test]
fn grima_bottoms_an_uncastable_hit() {
    combat_damage_cleanup(
        GrimaHit::Uncastable,
        "Gríma, Saruman's Footman",
        GRIMA,
        1,
        4,
    );
}

#[test]
fn grima_bottoms_a_fully_exhausted_library_without_a_hit() {
    combat_damage_cleanup(GrimaHit::Exhausted, "Gríma, Saruman's Footman", GRIMA, 1, 4);
}

#[test]
fn grima_empty_batch_leaves_the_older_card_exiled() {
    combat_damage_cleanup(
        GrimaHit::EmptyLibrary,
        "Gríma, Saruman's Footman",
        GRIMA,
        1,
        4,
    );
}

#[test]
fn dazzling_sphinx_returns_the_declined_hit() {
    const SPHINX: &str = "Flying
Whenever this creature deals combat damage to a player, that player exiles cards from the top of their library until they exile an instant or sorcery card. You may cast that card without paying its mana cost. Then that player puts the exiled cards that weren't cast this way on the bottom of their library in a random order.";
    combat_damage_cleanup(GrimaHit::Decline, "Dazzling Sphinx", SPHINX, 4, 5);
}

#[test]
fn chaos_wand_randomizes_the_target_opponents_exhausted_library() {
    const CHAOS_WAND: &str = "{4}, {T}: Target opponent exiles cards from the top of their library until they exile an instant or sorcery card. You may cast that card without paying its mana cost. Then put the exiled cards that weren't cast this way on the bottom of that library in a random order.";
    let mut orders = BTreeSet::new();
    for seed in [4, 19, 42, 93, 101, 109, 211, 495] {
        let mut board = scenario(2, seed);
        let wand = board
            .add_artifact_from_oracle(P0, "Chaos Wand", CHAOS_WAND)
            .id();
        for _ in 0..4 {
            board.add_basic_land(P0, ManaColor::Blue);
        }
        let untouched = land(&mut board, P0, "Island");
        let batch = [
            land(&mut board, P1, "Plains"),
            land(&mut board, P1, "Swamp"),
            land(&mut board, P1, "Mountain"),
        ];
        let mut runner = board.build();
        runner.activate(wand, 0).target_player(P1).resolve();
        assert!(runner.state().objects[&wand].tapped, "the Wand activated");
        assert_priority(&runner, 0);
        assert_bottom(&runner, P0, &[untouched], &[]);
        orders.insert(assert_bottom(&runner, P1, &[], &batch));
    }
    assert!(orders.len() > 1, "exhaustion still randomizes the batch");
}

#[test]
fn ryan_sinclair_declines_and_bottoms_only_this_batch() {
    const RYAN: &str = "Whenever Ryan attacks, exile cards from the top of your library until you exile a nonland card. You may cast the exiled card without paying its mana cost if it's a spell with mana value less than or equal to Ryan's power. Put the exiled cards not cast this way on the bottom of your library in a random order.";
    let mut orders = BTreeSet::new();
    for seed in [4, 19, 42, 93, 101, 109, 211, 495] {
        let mut board = scenario(2, seed);
        let prowler = board
            .add_creature_to_hand_from_oracle(P0, "Cemetery Prowler", 3, 4, PROWLER)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
            })
            .id();
        board.add_enchantment_from_oracle(P0, "Fervor", "Creatures you control have haste.");
        let ryan = board
            .add_creature_from_oracle(P1, "Ryan Sinclair", 2, 2, RYAN)
            .id();
        let stale = board.add_land_to_graveyard(P0, "Forest").id();
        let polymorph = add_true_polymorph(&mut board);
        for _ in 0..2 {
            board.add_basic_land(P0, ManaColor::Green);
        }
        for _ in 0..7 {
            board.add_basic_land(P0, ManaColor::Blue);
        }

        let unreached = land(&mut board, P0, "Island");
        let hit = board
            .add_spell_to_library_top(P0, "Revitalize", true)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::White],
            })
            .from_oracle_text("You gain 3 life. Draw a card.")
            .id();
        let batch = [
            land(&mut board, P0, "Plains"),
            land(&mut board, P0, "Swamp"),
            hit,
        ];

        let mut runner = board.build();
        runner.cast(prowler).resolve();
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&stale].zone, Zone::Exile);
        copy_attacker_with_older_exile(
            &mut runner,
            prowler,
            ryan,
            polymorph,
            stale,
            "Ryan Sinclair",
        );

        runner.advance_to_combat();
        runner
            .declare_attackers(&[(prowler, AttackTarget::Player(P1))])
            .expect("the Ryan copy attacks");
        runner.advance_until_stack_empty();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "expected the cast decision, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.state().objects[&hit].zone, Zone::Exile);
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("decline Ryan's hit");
        assert_priority(&runner, 0);
        assert_eq!(runner.state().objects[&stale].zone, Zone::Exile);
        orders.insert(assert_bottom(&runner, P0, &[unreached], &batch));
    }
    assert!(
        orders.len() > 1,
        "Ryan's bottom placement must vary across deterministic seeds"
    );
}

#[test]
fn jodah_randomizes_the_exhausted_library_when_its_trigger_resolves() {
    const JODAH: &str = "Legendary creatures you control get +X/+X, where X is the number of legendary creatures you control.\nWhenever you cast a legendary spell from your hand, exile cards from the top of your library until you exile a legendary nonland card with lesser mana value. You may cast that card without paying its mana cost. Put the rest on the bottom of your library in a random order.";
    let mut orders = BTreeSet::new();
    for seed in [4, 19, 42, 93, 101, 109, 211, 495] {
        let mut board = scenario(2, seed);
        let jodah = board
            .add_creature_from_oracle(P0, "Jodah, the Unifier", 5, 5, JODAH)
            .as_legendary()
            .id();
        let isamaru = board
            .add_creature_to_hand(P0, "Isamaru, Hound of Konda", 2, 2)
            .as_legendary()
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::White],
            })
            .id();
        let mana_source = board.add_basic_land(P0, ManaColor::White);
        let batch = [
            land(&mut board, P0, "Forest"),
            land(&mut board, P0, "Island"),
            land(&mut board, P0, "Mountain"),
        ];

        let mut runner = board.build();
        runner.cast(isamaru).commit();
        assert_priority(&runner, 2);
        assert_eq!(runner.state().objects[&isamaru].zone, Zone::Stack);
        assert!(
            runner.state().objects[&mana_source].tapped,
            "Isamaru costs white mana"
        );
        assert_eq!(
            runner.state().stack.last().map(|entry| entry.source_id),
            Some(jodah)
        );

        runner.resolve_top();
        assert_priority(&runner, 1);
        assert_eq!(runner.state().objects[&isamaru].zone, Zone::Stack);
        for id in batch {
            assert!(
                runner
                    .state()
                    .zone_changes_this_turn
                    .iter()
                    .any(|movement| movement.object_id == id
                        && movement.from_zone == Some(Zone::Library)
                        && movement.to_zone == Zone::Exile),
                "each returned card must have been exiled"
            );
        }
        orders.insert(assert_bottom(&runner, P0, &[], &batch));
    }
    assert!(
        orders.len() > 1,
        "Jodah must randomize the exhausted library"
    );
}

// CR 608.2g + CR 608.2c + CR 400.7j + CR 400.3: an exile-top instruction
// followed by a free-cast window "from among them" and "put the rest on the
// bottom … in a random order". "The rest" is the cards THIS instruction exiled
// that were not cast, put into their owner's library; a cast card is on the
// stack while the resolution finishes, and a card exiled with the same object
// by an earlier resolution is not among them.

const UHURA: &str = "Strange new worlds — {4}, {T}: Target opponent exiles the top X cards of their library, where X is the number of differently named lands you control. You may cast an instant or sorcery spell from among them without paying its mana cost. Then that player puts the rest on the bottom of their library in a random order.";
const HERALD: &str = "Flying\nWhen this creature enters, exile the top eight cards of your library. You may cast an Aura spell from among them without paying its mana cost. Then put the rest on the bottom of your library in a random order.\nWhenever this creature attacks, it gets +X/+X until end of turn, where X is the number of Auras you control.";
const COLLECTED_CONJURING: &str = "Exile the top six cards of your library. You may cast up to two sorcery spells with mana value 3 or less from among them without paying their mana costs. Put the exiled cards not cast this way on the bottom of your library in a random order.";
const MARCH_OF_OTHERWORLDLY_LIGHT: &str = "As an additional cost to cast this spell, you may exile any number of white cards from your hand. This spell costs {2} less to cast for each card exiled this way.\nExile target artifact, creature, or enchantment with mana value X or less.";

fn card_db() -> &'static engine::database::card_db::CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture")
}

/// Lieutenant Nyota Uhura with four lands of three distinct names (X = 3),
/// and P1's unreached `Wastes` at the bottom of its library.
fn uhura_board(seed: u64) -> (GameScenario, ObjectId, ObjectId) {
    let mut board = scenario(2, seed);
    let uhura = board
        .add_creature_from_oracle(P0, "Lieutenant Nyota Uhura", 2, 3, UHURA)
        .as_legendary()
        .id();
    for color in [
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Red,
        ManaColor::Green,
    ] {
        board.add_basic_land(P0, color);
    }
    let unreached = land(&mut board, P1, "Wastes");
    (board, uhura, unreached)
}

fn add_bolt_to_library_top(board: &mut GameScenario, player: PlayerId) -> ObjectId {
    board
        .add_spell_to_library_top(player, "Lightning Bolt", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Red],
        })
        .from_oracle_text("Lightning Bolt deals 3 damage to any target.")
        .id()
}

fn assert_exiled_this_turn(runner: &GameRunner, cards: &[ObjectId]) {
    for id in cards {
        assert!(
            runner
                .state()
                .zone_changes_this_turn
                .iter()
                .any(|movement| movement.object_id == *id
                    && movement.from_zone == Some(Zone::Library)
                    && movement.to_zone == Zone::Exile),
            "each batch card must have been exiled from the library"
        );
    }
}

/// R1: nothing castable — the three exiled cards go to the bottom of the
/// target opponent's library in a random order; P0's library is untouched.
#[test]
fn uhura_bottoms_the_whole_batch_when_nothing_is_castable() {
    let mut orders = BTreeSet::new();
    for seed in [4, 19, 42, 93, 101, 109, 211, 495] {
        let (mut board, uhura, unreached) = uhura_board(seed);
        let batch: Vec<_> = ["Plains", "Swamp", "Mountain"]
            .into_iter()
            .map(|name| land(&mut board, P1, name))
            .collect();
        let mut runner = board.build();
        runner.activate(uhura, 0).target_player(P1).resolve();
        assert_exiled_this_turn(&runner, &batch);
        assert_priority(&runner, 0);
        assert_bottom(&runner, P0, &[], &[]);
        orders.insert(assert_bottom(&runner, P1, &[unreached], &batch));
    }
    assert!(
        orders.len() > 1,
        "Uhura's bottom placement must vary across deterministic seeds"
    );
}

/// R2: a declined castable instant is part of "the rest".
#[test]
fn uhura_declined_instant_goes_to_the_bottom_with_the_rest() {
    let (mut board, uhura, unreached) = uhura_board(4);
    let bolt = add_bolt_to_library_top(&mut board, P1);
    let plains = land(&mut board, P1, "Plains");
    let swamp = land(&mut board, P1, "Swamp");
    let mut runner = board.build();
    runner.activate(uhura, 0).target_player(P1).resolve();
    cast_offer(&runner, &[bolt]);
    choose_cast(&mut runner, None);
    assert_priority(&runner, 0);
    assert_bottom(&runner, P1, &[unreached], &[plains, swamp, bolt]);
}

/// R3: the cast instant stays on the stack while the cleanup bottoms the
/// rest (CR 608.2g); it then resolves normally.
#[test]
fn uhura_cast_instant_stays_on_the_stack_while_the_rest_is_bottomed() {
    let (mut board, uhura, unreached) = uhura_board(4);
    let bolt = add_bolt_to_library_top(&mut board, P1);
    let plains = land(&mut board, P1, "Plains");
    let swamp = land(&mut board, P1, "Swamp");
    let mut runner = board.build();
    runner.activate(uhura, 0).target_player(P1).resolve();
    cast_offer(&runner, &[bolt]);
    choose_cast(&mut runner, Some(bolt));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "expected Bolt's target choice, got {}",
        runner.state().waiting_for.variant_name()
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("Bolt targets P1");
    assert_priority(&runner, 1);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Stack);
    assert_bottom(&runner, P1, &[unreached], &[plains, swamp]);

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), 17);
}

/// R5/R6 board: Cemetery Prowler attacks P1 and exiles P1's graveyard Forest,
/// then True Polymorph makes it a copy of a P1 Uhura. CR 707.2: the copy keeps
/// the object and its older exile link. P0 has ten Islands, so the copy's X is
/// 1. `library` names P1's library cards, bottom first.
fn uhura_copy_with_older_exile(
    library: &[&str],
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut board = scenario(2, 4);
    let attacker = board
        .add_creature_from_oracle(P0, "Cemetery Prowler", 3, 4, PROWLER)
        .id();
    let donor = board
        .add_creature_from_oracle(P1, "Lieutenant Nyota Uhura", 2, 3, UHURA)
        .as_legendary()
        .id();
    let stale = board.add_land_to_graveyard(P1, "Forest").id();
    let polymorph = add_true_polymorph(&mut board);
    for _ in 0..10 {
        board.add_basic_land(P0, ManaColor::Blue);
    }
    let library = library
        .iter()
        .map(|name| land(&mut board, P1, name))
        .collect();
    let mut runner = board.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("Cemetery Prowler attacks P1");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&stale].zone, Zone::Exile);
    copy_attacker_with_older_exile(
        &mut runner,
        attacker,
        donor,
        polymorph,
        stale,
        "Lieutenant Nyota Uhura",
    );
    (runner, attacker, stale, library)
}

/// R5: a card exiled with the same object by an earlier ability is not among
/// "the rest" of this resolution and stays in exile.
#[test]
fn uhura_copy_leaves_an_older_same_source_exile_in_exile() {
    let (mut runner, attacker, stale, library) = uhura_copy_with_older_exile(&["Wastes", "Plains"]);
    let [unreached, plains] = library[..] else {
        panic!("two library cards");
    };
    runner.activate(attacker, 0).target_player(P1).resolve();
    assert_priority(&runner, 0);
    assert_eq!(
        runner.state().objects[&stale].zone,
        Zone::Exile,
        "an earlier same-source card must stay exiled"
    );
    assert_bottom(&runner, P1, &[unreached], &[plains]);
}

/// R6: an empty batch moves nothing, even with an older same-source exile.
#[test]
fn uhura_copy_empty_batch_leaves_the_older_card_exiled() {
    let (mut runner, attacker, stale, _) = uhura_copy_with_older_exile(&[]);
    runner.activate(attacker, 0).target_player(P1).resolve();
    assert!(
        runner.state().objects[&attacker].tapped,
        "the copy's ability activated"
    );
    assert_priority(&runner, 0);
    assert_eq!(runner.state().objects[&stale].zone, Zone::Exile);
    assert!(runner.state().players[1].library.is_empty());
}

/// Herald of Amity in hand ({3}{W}, four Plains), P1's Grizzly Bears as the
/// Aura's host, and P0's library: seven lands on top of Pacifism, with
/// Memnite unreached at the bottom.
fn herald_board() -> (
    GameScenario,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    Vec<ObjectId>,
) {
    let db = card_db();
    let mut board = scenario(2, 4);
    let herald = board
        .add_creature_to_hand_from_oracle(P0, "Herald of Amity", 2, 2, HERALD)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::White],
        })
        .id();
    for _ in 0..4 {
        board.add_basic_land(P0, ManaColor::White);
    }
    let bears = board.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let pacifism = board.add_real_card(P0, "Pacifism", Zone::Library, db);
    let memnite = board.add_real_card(P0, "Memnite", Zone::Library, db);
    let seven = [
        "Plains", "Swamp", "Mountain", "Island", "Forest", "Wastes", "Plains",
    ]
    .into_iter()
    .map(|name| land(&mut board, P0, name))
    .collect();
    (board, herald, bears, pacifism, memnite, seven)
}

fn resolve_herald_to_its_offer(runner: &mut GameRunner, herald: ObjectId, pacifism: ObjectId) {
    runner.cast(herald).commit();
    runner.resolve_top();
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        runner
            .act(GameAction::PassPriority)
            .expect("resolve Herald's enters trigger");
    }
    cast_offer(runner, &[pacifism]);
}

/// R7: the trigger casts Pacifism from among the eight; the other seven go to
/// the bottom of P0's library while Pacifism is on the stack.
#[test]
fn herald_casts_an_aura_and_bottoms_the_other_seven() {
    let (board, herald, bears, pacifism, memnite, seven) = herald_board();
    let mut runner = board.build();
    resolve_herald_to_its_offer(&mut runner, herald, pacifism);
    choose_cast(&mut runner, Some(pacifism));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("Pacifism enchants the Bears");
    assert_priority(&runner, 1);
    assert_eq!(runner.state().objects[&pacifism].zone, Zone::Stack);
    assert_bottom(&runner, P0, &[memnite], &seven);

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&pacifism].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&pacifism].attached_to,
        Some(AttachTarget::Object(bears))
    );
    assert_bottom(&runner, P0, &[memnite], &seven);
}

/// R8: declining the cast bottoms all eight.
#[test]
fn herald_decline_bottoms_all_eight() {
    let (board, herald, _, pacifism, memnite, mut eight) = herald_board();
    eight.push(pacifism);
    let mut runner = board.build();
    resolve_herald_to_its_offer(&mut runner, herald, pacifism);
    choose_cast(&mut runner, None);
    assert_priority(&runner, 0);
    assert_bottom(&runner, P0, &[memnite], &eight);
}

/// R9: Collected Conjuring casts two sorceries from among the six; the four
/// uncast lands go to the bottom while both sorceries are on the stack.
#[test]
fn collected_conjuring_bottoms_the_rest_while_both_casts_are_on_the_stack() {
    let db = card_db();
    let mut board = scenario(2, 4);
    let conjuring = board
        .add_spell_to_hand_from_oracle(P0, "Collected Conjuring", false, COLLECTED_CONJURING)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
        })
        .id();
    for color in [
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Red,
    ] {
        board.add_basic_land(P0, color);
    }
    let first = board.add_real_card(P0, "Sacred Nectar", Zone::Library, db);
    let second = board.add_real_card(P0, "Sacred Nectar", Zone::Library, db);
    let memnite = board.add_real_card(P0, "Memnite", Zone::Library, db);
    let lands: Vec<_> = ["Plains", "Swamp", "Mountain", "Island"]
        .into_iter()
        .map(|name| land(&mut board, P0, name))
        .collect();
    let mut runner = board.build();
    let life_before = runner.life(P0);
    runner.cast(conjuring).commit();
    runner.resolve_top();
    cast_offer(&runner, &[first, second]);
    choose_cast(&mut runner, Some(first));
    cast_offer(&runner, &[second]);
    choose_cast(&mut runner, Some(second));
    assert_priority(&runner, 2);
    assert_bottom(&runner, P0, &[memnite], &lands);

    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), life_before + 8);
}

/// R10/R11 board: Uhura (X = 3) over P1's library of Swamp, Plains and March
/// of Otherworldly Light on top of an unreached Wastes; Savannah Lions in P0's
/// hand for March's cost, and P1's Memnite as March's target.
struct MarchBoard {
    runner: GameRunner,
    unreached: ObjectId,
    rest: [ObjectId; 2],
    march: ObjectId,
    lions: ObjectId,
    memnite: ObjectId,
}

/// Activates Uhura, casts March from the window at Memnite, accepts March's
/// optional "exile any number of white cards" cost, and exiles Savannah Lions
/// for it when `lions_as_cost`, otherwise no card.
fn uhura_casts_march(lions_as_cost: bool) -> MarchBoard {
    let db = card_db();
    let (mut board, uhura, unreached) = uhura_board(4);
    let lions = board.add_real_card(P0, "Savannah Lions", Zone::Hand, db);
    let memnite = board.add_real_card(P1, "Memnite", Zone::Battlefield, db);
    let march = board
        .add_spell_to_library_top(P1, "March of Otherworldly Light", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::X, ManaCostShard::White],
        })
        .from_oracle_text(MARCH_OF_OTHERWORLDLY_LIGHT)
        .id();
    let rest = [
        land(&mut board, P1, "Plains"),
        land(&mut board, P1, "Swamp"),
    ];
    let mut runner = board.build();
    runner.activate(uhura, 0).target_player(P1).resolve();
    cast_offer(&runner, &[march]);
    choose_cast(&mut runner, Some(march));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "expected March's target choice, got {}",
        runner.state().waiting_for.variant_name()
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(memnite)),
        })
        .expect("March targets Memnite");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "expected March's optional cost, got {}",
        runner.state().waiting_for.variant_name()
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("accept March's additional cost");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
        "expected the exile-from-hand cost choice, got {}",
        runner.state().waiting_for.variant_name()
    );
    select(
        &mut runner,
        if lions_as_cost { vec![lions] } else { vec![] },
    );
    MarchBoard {
        runner,
        unreached,
        rest,
        march,
        lions,
        memnite,
    }
}

/// R10: CR 400.7j + CR 601.2h — a card exiled to pay the cast spell's cost
/// belongs to that spell's "exiled this way", not to Uhura's "the rest". The
/// batch's uncast cards still go to the bottom of P1's library; the cost card
/// stays in exile.
#[test]
fn uhura_march_cost_exile_does_not_rebind_the_rest() {
    let MarchBoard {
        mut runner,
        unreached,
        rest,
        march,
        lions,
        memnite,
    } = uhura_casts_march(true);
    assert_priority(&runner, 1);
    assert_eq!(runner.state().objects[&march].zone, Zone::Stack);
    assert_bottom(&runner, P1, &[unreached], &rest);
    assert_eq!(runner.state().objects[&lions].zone, Zone::Exile);
    assert_bottom(&runner, P0, &[], &[]);

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&memnite].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&march].zone, Zone::Graveyard);
}

/// R11: CR 400.7j + CR 601.2h — accepting March's cost with no card exiled
/// still publishes a cost set; the batch is still bottomed.
#[test]
fn uhura_march_empty_cost_exile_does_not_rebind_the_rest() {
    let MarchBoard {
        runner,
        unreached,
        rest,
        march,
        lions,
        ..
    } = uhura_casts_march(false);
    assert_priority(&runner, 1);
    assert_eq!(runner.state().objects[&march].zone, Zone::Stack);
    assert_bottom(&runner, P1, &[unreached], &rest);
    assert_eq!(runner.state().objects[&lions].zone, Zone::Hand);
}
