//! CR 601.2c + CR 608.2b: per-opponent choices and their resolution.
use crate::support::shared_card_db;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SHELLSHOCK: &str = "For each opponent, choose up to one target creature that player controls. Shellshock deals X damage to each of those creatures. You create a Mutagen token for each creature dealt damage this way. (They're artifacts with \"{1}, {T}, Sacrifice this token: Put a +1/+1 counter on target creature. Activate only as a sorcery.\")";
const MEGA_FLARE: &str = "Kicker {3}{R}{R}\nIf this spell was kicked, create a 6/6 red Dragon creature token with flying.\nFor each opponent, choose up to one target creature that player controls. Mega Flare deals damage equal to the greatest power among creatures you control to each of the chosen creatures.";

const P2: PlayerId = PlayerId(2);
const BOTH: [bool; 2] = [true, true];
const SECOND: [bool; 2] = [false, true];
const NEITHER: [bool; 2] = [false, false];

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn table() -> GameScenario {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        s.with_library_top(player, &["Top", "Next"]);
    }
    s.with_mana_pool(
        P0,
        [
            ManaType::Red,
            ManaType::Green,
            ManaType::White,
            ManaType::Blue,
        ]
        .into_iter()
        .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
        .collect(),
    );
    s
}

struct Board {
    game: GameRunner,
    spell: ObjectId,
    own: ObjectId,
    walls: [ObjectId; 2],
    response: Option<ObjectId>,
}

/// The two spells are parsed from their printed text, so these tests cover the
/// parser as well as the engine. Every other card comes from the fixture.
fn board(name: &str, response: Option<&str>) -> Board {
    let mut s = table();
    let (instant, text, shards, generic) = match name {
        "Shellshock" => (
            true,
            SHELLSHOCK,
            vec![ManaCostShard::X, ManaCostShard::Red],
            0,
        ),
        "Mega Flare" => (false, MEGA_FLARE, vec![ManaCostShard::Red], 2),
        other => panic!("no printed text for {other}"),
    };
    let spell = s
        .add_spell_to_hand_from_oracle(P0, name, instant, text)
        .with_mana_cost(ManaCost::Cost { shards, generic })
        .id();
    let own = card(&mut s, P0, "Rumbling Baloth", Zone::Battlefield);
    let walls = [P1, P2].map(|p| card(&mut s, p, "Wall of Stone", Zone::Battlefield));
    let response = response.map(|name| card(&mut s, P0, name, Zone::Hand));
    Board {
        game: s.build(),
        spell,
        own,
        walls,
        response,
    }
}

fn finish(r: &mut GameRunner, entry: ObjectId, expected: StackResolutionOutcome) -> Vec<GameEvent> {
    let mut events: Vec<GameEvent> = Vec::new();
    for _ in 0..32 {
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        if r.state().stack.is_empty() {
            assert!(events.iter().any(|e| matches!(e, GameEvent::StackResolved { object_id, outcome } if *object_id == entry && *outcome == expected)), "{events:?}");
            return events;
        }
        events.extend(r.act(GameAction::PassPriority).expect("pass").events);
    }
    panic!("stack did not clear")
}

// CR 115.10a: nested choices expose a seat prompt, but only the object is targeted.
fn announce(
    r: &mut GameRunner,
    source: ObjectId,
    objects: [ObjectId; 2],
    picks: [bool; 2],
    mut x: Option<u32>,
    mut kicker: Option<bool>,
    bulk: bool,
) -> ObjectId {
    let mut offered = false;
    for _ in 0..12 {
        let action = match &r.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX {
                value: x.take().expect("X"),
            },
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost {
                index: usize::from(!kicker.take().expect("kicker")),
            },
            WaitingFor::TargetSelection {
                player,
                target_slots,
                selection,
                ..
            } => {
                offered = true;
                assert_eq!(*player, P0);
                assert_eq!(target_slots.len(), 4);
                for (i, seat) in [P1, P2].into_iter().enumerate() {
                    assert_eq!(target_slots[2 * i].legal_targets, [TargetRef::Player(seat)]);
                    assert!(!target_slots[2 * i].optional);
                    assert_eq!(
                        target_slots[2 * i + 1].legal_targets,
                        [TargetRef::Object(objects[i])]
                    );
                    assert!(target_slots[2 * i + 1].optional);
                }
                if bulk {
                    assert_eq!(picks, BOTH);
                    GameAction::SelectTargets {
                        targets: target_slots
                            .iter()
                            .map(|slot| slot.legal_targets[0].clone())
                            .collect(),
                    }
                } else {
                    let i = selection.current_slot;
                    let target = (i % 2 == 0 || picks[i / 2])
                        .then(|| target_slots[i].legal_targets[0].clone());
                    GameAction::ChooseTarget { target }
                }
            }
            WaitingFor::Priority { .. } => {
                assert!(offered && x.is_none() && kicker.is_none());
                let entry = r.state().stack.last().expect("committed");
                assert_eq!(entry.source_id, source);
                let expected = objects
                    .into_iter()
                    .zip(picks)
                    .filter_map(|(id, pick)| pick.then_some(TargetRef::Object(id)))
                    .collect::<Vec<_>>();
                assert_eq!(
                    declared_targets_in_chain(entry.ability().unwrap()),
                    expected
                );
                return entry.id;
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).expect("announce");
    }
    panic!("announcement did not finish")
}

impl Board {
    fn cast(
        &mut self,
        picks: [bool; 2],
        x: Option<u32>,
        kicker: Option<bool>,
        bulk: bool,
    ) -> ObjectId {
        self.game
            .act(GameAction::CastSpell {
                object_id: self.spell,
                card_id: self.game.state().objects[&self.spell].card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast");
        announce(
            &mut self.game,
            self.spell,
            self.walls,
            picks,
            x,
            kicker,
            bulk,
        )
    }

    fn respond(&mut self, target: ObjectId) {
        let spell = self.response.unwrap();
        self.game.cast(spell).target_object(target).commit();
        assert_eq!(self.game.state().stack.len(), 2);
        assert_eq!(self.game.state().stack.last().unwrap().source_id, spell);
    }

    fn damage(&self, id: ObjectId) -> u32 {
        self.game.state().objects[&id].damage_marked(Reader::Outside)
    }

    fn tokens(&self, name: &str) -> usize {
        self.game
            .state()
            .objects
            .values()
            .filter(|o| {
                o.zone == Zone::Battlefield && o.is_token && o.controller == P0 && o.name == name
            })
            .count()
    }

    fn check(&self, damage: [u32; 2], mutagens: usize, dragons: usize) {
        assert_eq!(self.game.state().objects[&self.spell].zone, Zone::Graveyard);
        assert_eq!([P0, P1, P2].map(|p| self.game.life(p)), [20; 3]);
        assert_eq!(self.damage(self.own), 0);
        for id in self.walls {
            assert_eq!(self.game.state().objects[&id].zone, Zone::Battlefield);
        }
        assert_eq!(self.walls.map(|id| self.damage(id)), damage);
        assert_eq!(self.tokens("Mutagen"), mutagens);
        assert_eq!(self.tokens("Dragon"), dragons);
    }
}

// CR 120.8 + CR 115.6: zero damage and zero picks both produce no Mutagens.
#[test]
fn shellshock_counts_only_damaged_creatures() {
    for (picks, x, damage, count) in [
        (BOTH, 2, [2, 2], 2),
        (SECOND, 2, [0, 2], 1),
        (BOTH, 0, [0, 0], 0),
    ] {
        let mut b = board("Shellshock", None);
        let entry = b.cast(picks, Some(x), None, false);
        finish(&mut b.game, entry, StackResolutionOutcome::Resolved);
        b.check(damage, count, 0);
    }
}

#[test]
fn shellshock_declining_both_does_not_reuse_an_older_set() {
    let mut b = board("Shellshock", Some("Incinerate"));
    let first = b.walls[0];
    b.game
        .cast(b.response.unwrap())
        .target_object(first)
        .resolve();
    assert_eq!(b.damage(first), 3);
    assert!(b
        .game
        .state()
        .tracked_object_sets
        .values()
        .any(|ids| ids.contains(&first)));
    let entry = b.cast(NEITHER, Some(2), None, false);
    finish(&mut b.game, entry, StackResolutionOutcome::Resolved);
    b.check([3, 0], 0, 0);
}

// CR 615.6: prevented damage never happens.
#[test]
fn shellshock_prevention_excludes_only_the_shielded_recipient() {
    for second in [true, false] {
        let mut b = board("Shellshock", Some("Shielded Passage"));
        let entry = b.cast([true, second], Some(2), None, false);
        b.respond(b.walls[0]);
        let events = finish(&mut b.game, entry, StackResolutionOutcome::Resolved);
        assert!(events.iter().any(|e| matches!(e, GameEvent::DamagePrevented { target: TargetRef::Object(id), amount: 2, .. } if *id == b.walls[0])));
        b.check([0, if second { 2 } else { 0 }], usize::from(second), 0);
    }
}

// CR 400.7 + CR 608.2b: the other target remains legal.
#[test]
fn shellshock_rechecks_incarnation_and_controller() {
    for response in ["Flicker of Fate", "Ray of Command"] {
        let mut b = board("Shellshock", Some(response));
        let first = b.walls[0];
        let before = b.game.state().objects[&first].incarnation;
        let entry = b.cast(BOTH, Some(2), None, false);
        b.respond(first);
        finish(&mut b.game, entry, StackResolutionOutcome::Resolved);
        let after = &b.game.state().objects[&first];
        if response == "Flicker of Fate" {
            assert!(after.incarnation > before);
        } else {
            assert_eq!(after.controller, P0);
        }
        b.check([0, 2], 1, 0);
    }
}

// CR 800.4a + CR 608.2b: the remaining opponent keeps their own slot.
#[test]
fn shellshock_survives_one_concession() {
    let mut b = board("Shellshock", None);
    let entry = b.cast(BOTH, Some(2), None, false);
    let departure = b
        .game
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    assert!(departure
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::PlayerEliminated { player_id: P1, .. })));
    assert_eq!(b.game.state().objects[&b.walls[0]].zone, Zone::Exile);
    finish(&mut b.game, entry, StackResolutionOutcome::Resolved);
    assert_eq!(b.damage(b.walls[1]), 2);
    assert_eq!(b.tokens("Mutagen"), 1);
}

// CR 608.2c + CR 608.2h + CR 702.33d: the Dragon exists when power is read.
#[test]
fn mega_flare_counts_the_dragon_and_respects_declines() {
    for kicked in [false, true] {
        for picks in [BOTH, SECOND, NEITHER] {
            let mut b = board("Mega Flare", None);
            let entry = b.cast(picks, None, Some(kicked), picks == BOTH);
            finish(&mut b.game, entry, StackResolutionOutcome::Resolved);
            let amount = if kicked { 6 } else { 4 };
            b.check(
                picks.map(|pick| if pick { amount } else { 0 }),
                0,
                usize::from(kicked),
            );
        }
    }
}

// CR 608.2h: use the greatest power on resolution.
#[test]
fn mega_flare_reads_a_response_that_outgrows_the_dragon() {
    let mut b = board("Mega Flare", Some("Giant Growth"));
    let entry = b.cast(BOTH, None, Some(true), false);
    b.respond(b.own);
    finish(&mut b.game, entry, StackResolutionOutcome::Resolved);
    b.check([7, 7], 0, 1);
}

// CR 608.2b: losing the only target stops even the earlier token instruction.
#[test]
fn mega_flare_all_targets_illegal_makes_no_dragon() {
    let mut b = board("Mega Flare", Some("Ray of Command"));
    let entry = b.cast(SECOND, None, Some(true), false);
    b.respond(b.walls[1]);
    finish(
        &mut b.game,
        entry,
        StackResolutionOutcome::AllTargetsIllegal,
    );
    assert_eq!(b.game.state().objects[&b.walls[1]].controller, P0);
    b.check([0, 0], 0, 0);
}

// CR 606.4 + CR 608.2c: the graveyard choices belong to the instruction after the draw.
#[test]
fn tasha_draws_once_and_exiles_both_opponents_cards() {
    let mut s = table();
    let tasha = card(&mut s, P0, "Tasha, the Witch Queen", Zone::Battlefield);
    let spells = [P1, P2].map(|p| card(&mut s, p, "Lightning Bolt", Zone::Graveyard));
    let own = card(&mut s, P0, "Lightning Bolt", Zone::Graveyard);
    let mut r = s.build();
    let before = r.state().players[0].hand.len();
    r.act(GameAction::ActivateAbility {
        source_id: tasha,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate +1");
    let entry = announce(&mut r, tasha, spells, BOTH, None, None, false);
    finish(&mut r, entry, StackResolutionOutcome::Resolved);
    assert_eq!(r.state().players[0].hand.len(), before + 1);
    assert_eq!(r.state().objects[&own].zone, Zone::Graveyard);
    for id in spells {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
}
