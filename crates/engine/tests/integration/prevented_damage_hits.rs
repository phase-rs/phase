//! `DamagePrevented.hits` / `is_combat`: the display-only account of who would
//! have dealt the damage a prevention stopped (CR 615.13), through the real
//! combat and resolution pipelines.

use std::collections::BTreeMap;

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::engine::select_priority_passing_mode;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::{AbilityCost, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::display_only::rules_projection;
use engine::types::events::{GameEvent, PreventedHit};
use engine::types::game_state::{
    CastPaymentMode, CombatDamageAssignmentMode, DamageKind, PriorityPassingMode,
    ReplacementCandidateSummary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{prevent_point_action, restore, save, shared_card_db};

/// One source's share: source, amount, kind, and how many of its hits the shield ended.
type Share = (ObjectId, u32, Option<DamageKind>, Option<u32>);

/// One prevention event, flattened: recipient, amount, shares sorted by source, and the
/// combat flag. Read field by field, because display-only values always compare equal.
type Prevented = (TargetRef, u32, Vec<Share>, Option<bool>);

const COMBAT: Option<DamageKind> = Some(DamageKind::Combat);
const NONCOMBAT: Option<DamageKind> = Some(DamageKind::Noncombat);

/// A share whose hit the shield brought to 0.
fn ended(source: ObjectId, amount: u32, kind: Option<DamageKind>) -> Share {
    (source, amount, kind, Some(1))
}

/// A share whose hit went on after the shield.
fn partial(source: ObjectId, amount: u32, kind: Option<DamageKind>) -> Share {
    (source, amount, kind, Some(0))
}

fn prevented(events: &[GameEvent]) -> Vec<Prevented> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented {
                target,
                amount,
                hits,
                is_combat,
                ..
            } => {
                let mut shares: Vec<_> = hits
                    .get()
                    .iter()
                    .map(
                        |PreventedHit {
                             source_id,
                             amount,
                             kind,
                             ended,
                         }| (*source_id, *amount, *kind, *ended),
                    )
                    .collect();
                shares.sort();
                Some((target.clone(), *amount, shares, *is_combat.get()))
            }
            _ => None,
        })
        .collect()
}

/// What one action brought.
struct Response {
    /// The combat P1's client showed before the action.
    combat: serde_json::Value,
    events: Vec<GameEvent>,
    /// `events` as P1 received them.
    seen: Vec<GameEvent>,
}

fn respond(runner: &mut GameRunner, action: GameAction) -> Response {
    let shown = filter_state_for_viewer(runner.state(), P1);
    let combat = serde_json::to_value(&shown.combat).expect("combat serializes");
    let events = runner.act(action).expect("legal action").events;
    let seen = filter_events_for_viewer(&events, runner.state(), P1);
    Response {
        combat,
        events,
        seen,
    }
}

/// Declare `attacks` and play out combat, blocking as given, returning every
/// response from the attack declaration on. Where CR 510.1c lets the attacker's
/// controller choose the division, this driver assigns lethal damage to each
/// blocker when it can and the rest as trample damage; otherwise it chooses an
/// even split, with the remainder on the last blocker.
/// `answer` answers each replacement choice.
fn fight_answering(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
    blocks: &[(ObjectId, ObjectId)],
    mut answer: impl FnMut(&mut GameRunner) -> GameAction,
) -> Vec<Response> {
    runner.advance_to_combat();
    let mut responses = vec![respond(
        runner,
        GameAction::DeclareAttackers {
            attacks: attacks.to_vec(),
            bands: vec![],
        },
    )];
    for _ in 0..64 {
        if matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ) {
            break;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: blocks.to_vec(),
            },
            WaitingFor::AssignCombatDamage {
                total_damage,
                blockers,
                ..
            } => {
                let mut assignments: Vec<_> = blockers
                    .iter()
                    .map(|slot| (slot.blocker_id, slot.lethal_minimum))
                    .collect();
                let mut lethal: u32 = assignments.iter().map(|(_, damage)| damage).sum();
                if lethal > *total_damage {
                    let count = assignments.len() as u32;
                    for (_, damage) in &mut assignments {
                        *damage = total_damage / count;
                    }
                    assignments.last_mut().unwrap().1 += total_damage % count;
                    lethal = *total_damage;
                }
                GameAction::AssignCombatDamage {
                    mode: CombatDamageAssignmentMode::Normal,
                    assignments,
                    trample_damage: total_damage - lethal,
                    controller_damage: 0,
                }
            }
            WaitingFor::ReplacementChoice { .. } => answer(runner),
            other => panic!("unexpected prompt in combat: {other:?}"),
        };
        responses.push(respond(runner, action));
    }
    assert!(
        matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ),
        "combat must finish"
    );
    responses
}

#[test]
fn fog_names_every_attacker_and_blocker_that_would_have_dealt_damage() {
    let mut board = Board::new(&[
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Craw Wurm", Zone::Battlefield),
        (P1, "Rhox Faithmender", Zone::Battlefield),
        (P1, "Fog", Zone::Hand),
    ]);
    board.p1_casts("Fog", None);
    board.fight(
        &["Grizzly Bears", "Hill Giant", "Craw Wurm"],
        &[("Rhox Faithmender", "Craw Wurm")],
        no_choice,
    );

    let [bears, giant, wurm, rhox] = [
        "Grizzly Bears",
        "Hill Giant",
        "Craw Wurm",
        "Rhox Faithmender",
    ]
    .map(|name| board.id(name));
    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one combat damage response");
    };
    assert!(dealt.is_empty());
    let mut reports = reports.clone();
    reports.sort_by_key(|report| report.0.clone());
    let mut open = vec![ended(bears, 2, COMBAT), ended(giant, 3, COMBAT)];
    open.sort();
    assert_eq!(
        reports,
        vec![
            (
                TargetRef::Object(wurm),
                1,
                vec![ended(rhox, 1, COMBAT)],
                Some(true)
            ),
            (
                TargetRef::Object(rhox),
                6,
                vec![ended(wurm, 6, COMBAT)],
                Some(true)
            ),
            (TargetRef::Player(P1), 5, open, Some(true)),
        ]
    );
    assert_eq!(board.runner.life(P1), 20);
}

/// A wide attack under Fog lists every attacker with its own share, by source id
/// whatever the order of the attack.
#[test]
fn a_wide_attack_under_fog_lists_every_attacker_with_its_share() {
    const ATTACKERS: [(&str, u32); 6] = [
        ("Llanowar Elves", 1),
        ("Grizzly Bears", 2),
        ("Hill Giant", 3),
        ("Serra Angel", 4),
        ("Baneslayer Angel", 5),
        ("Craw Wurm", 6),
    ];
    let mut cards: Vec<_> = (0..150)
        .map(|index| (P0, ATTACKERS[index % ATTACKERS.len()].0, Zone::Battlefield))
        .collect();
    cards.push((P1, "Fog", Zone::Hand));
    let mut board = Board::new(&cards);
    board.p1_casts("Fog", None);
    let mut attackers: Vec<(ObjectId, AttackTarget)> = board
        .cards
        .iter()
        .filter(|(name, _)| *name != "Fog")
        .map(|(_, id)| (*id, AttackTarget::Player(P1)))
        .collect();
    attackers.reverse();
    let power = |name: &str| {
        ATTACKERS
            .iter()
            .find(|(card, _)| *card == name)
            .expect("a printed attacker")
            .1
    };
    let (mut first_strike, mut regular) = (Vec::new(), Vec::new());
    for &(name, id) in &board.cards {
        if name == "Fog" {
            continue;
        }
        let share = ended(id, power(name), COMBAT);
        // Baneslayer Angel has first strike; it does not deal in the regular step.
        if name == "Baneslayer Angel" {
            first_strike.push(share);
        } else {
            regular.push(share);
        }
    }
    board.fight_ids(&attackers, &[], no_choice);

    assert_eq!(
        board.outcomes(),
        vec![
            (
                vec![],
                vec![(TargetRef::Player(P1), 125, first_strike, Some(true))]
            ),
            (
                vec![],
                vec![(TargetRef::Player(P1), 400, regular, Some(true))]
            ),
        ]
    );
}

#[test]
fn a_partly_prevented_hit_lists_only_the_prevented_part() {
    let mut board = Board::new(&[
        (P0, "Craw Wurm", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    board.fight(&["Craw Wurm"], &[], no_choice);

    let wurm = board.id("Craw Wurm");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(wurm, to_p1.clone(), 2)],
            vec![(to_p1, 4, vec![partial(wurm, 4, COMBAT)], Some(true))]
        )]
    );
    assert_eq!(board.runner.life(P1), 18);
}

/// CR 615.7: two attackers share one shield; the shares add up to what it stopped.
#[test]
fn attackers_sharing_one_shield_add_up_to_its_amount() {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    let giants: Vec<_> = board.ids("Hill Giant").collect();
    let [one, two] = [giants[0], giants[1]];
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let mut points = 0;
    board.fight(&["Hill Giant", "Hill Giant"], &[], |runner| {
        points += 1;
        prevent_point_action(
            runner.state(),
            P1,
            None,
            TargetRef::Player(P1),
            &[one, two],
            one,
        )
    });
    assert_eq!(points, 3);

    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(two, to_p1.clone(), 2)],
            vec![(
                to_p1,
                4,
                vec![ended(one, 3, COMBAT), partial(two, 1, COMBAT)],
                Some(true)
            )]
        )]
    );
    assert_eq!(board.runner.life(P1), 18);
}

/// CR 122.1c: a shield counter prevents combat damage and names the attacker too.
#[test]
fn a_shield_counter_names_the_creature_it_stopped() {
    let mut board = Board::new(&[
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P1, "Hill Giant", Zone::Battlefield),
        (P1, "Boon of Safety", Zone::Hand),
    ]);
    let giant = board.id("Hill Giant");
    board.p1_casts("Boon of Safety", Some(TargetRef::Object(giant)));
    board.fight(
        &["Grizzly Bears"],
        &[("Hill Giant", "Grizzly Bears")],
        no_choice,
    );

    let bears = board.id("Grizzly Bears");
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(giant, TargetRef::Object(bears), 3)],
            vec![(
                TargetRef::Object(giant),
                2,
                vec![ended(bears, 2, COMBAT)],
                Some(true)
            )]
        )]
    );
}

#[test]
fn two_shields_each_report_their_own_share() {
    let mut board = Board::new(&[
        (P0, "Ancient Brontodon", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    let hands: Vec<_> = board.ids("Mending Hands").collect();
    for hand in hands {
        board.p1_casts_card(hand, Some(TargetRef::Player(P1)));
    }
    board.fight(&["Ancient Brontodon"], &[], |_| {
        GameAction::ChooseReplacement { index: 0 }
    });

    let brontodon = board.id("Ancient Brontodon");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(brontodon, to_p1.clone(), 1)],
            vec![
                (
                    to_p1.clone(),
                    4,
                    vec![partial(brontodon, 4, COMBAT)],
                    Some(true)
                ),
                (to_p1, 4, vec![partial(brontodon, 4, COMBAT)], Some(true)),
            ]
        )]
    );
    assert_eq!(board.runner.life(P1), 19);
}

#[test]
fn each_combat_damage_step_reports_only_its_own_hits() {
    let mut board = Board::new(&[
        (P0, "Fencing Ace", Zone::Battlefield),
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Fog", Zone::Hand),
    ]);
    board.p1_casts("Fog", None);
    board.fight(&["Fencing Ace", "Hill Giant"], &[], no_choice);

    let [ace, giant] = ["Fencing Ace", "Hill Giant"].map(|name| board.id(name));
    let to_p1 = TargetRef::Player(P1);
    let report = |amount: u32, hits: Vec<Share>| (to_p1.clone(), amount, hits, Some(true));
    // CR 510.4: only the double striker deals damage in the first step.
    assert_eq!(
        board.outcomes(),
        vec![
            (vec![], vec![report(1, vec![ended(ace, 1, COMBAT)])]),
            (
                vec![],
                vec![report(
                    4,
                    vec![ended(ace, 1, COMBAT), ended(giant, 3, COMBAT)]
                )]
            ),
        ]
    );
}

/// CR 615.5: Comeuppance deals its damage back during the same combat damage
/// step, and one shield stops it together with the blocker's combat damage. The
/// event covers both kinds, so it names neither; each share names its own.
#[test]
fn a_shield_that_stops_combat_and_reflected_damage_names_both_and_no_kind() {
    let mut board = Board::new(&[
        (P0, "War Mammoth", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P0, "Safe Passage", Zone::Hand),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    let passage = board.id("Safe Passage");
    board.runner.cast(passage).resolve();
    board.p1_casts("Comeuppance", None);
    board.fight(
        &["War Mammoth"],
        &[("Grizzly Bears", "War Mammoth")],
        no_choice,
    );

    let [mammoth, bears, comeuppance] =
        ["War Mammoth", "Grizzly Bears", "Comeuppance"].map(|name| board.id(name));
    let mut shares = vec![ended(bears, 2, COMBAT), ended(comeuppance, 1, NONCOMBAT)];
    shares.sort();
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(mammoth, TargetRef::Object(bears), 2)],
            vec![
                (TargetRef::Object(mammoth), 3, shares, None),
                (
                    TargetRef::Player(P1),
                    1,
                    vec![ended(mammoth, 1, COMBAT)],
                    Some(true)
                ),
            ]
        )]
    );
}

/// CR 122.1c: the same counter outside combat, where nothing is batched.
#[test]
fn a_shield_counter_names_the_spell_it_stopped() {
    let mut board = Board::new(&[
        (P0, "Lightning Bolt", Zone::Hand),
        (P1, "Hill Giant", Zone::Battlefield),
        (P1, "Boon of Safety", Zone::Hand),
    ]);
    let giant = board.id("Hill Giant");
    board.p1_casts("Boon of Safety", Some(TargetRef::Object(giant)));
    board.p0_casts("Lightning Bolt", TargetRef::Object(giant));

    let bolt = board.id("Lightning Bolt");
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![(
                TargetRef::Object(giant),
                3,
                vec![ended(bolt, 3, NONCOMBAT)],
                Some(false)
            )]
        )]
    );
}

#[test]
fn a_prevented_spell_reports_the_spell_and_no_combat() {
    let mut board = Board::new(&[
        (P0, "Lightning Bolt", Zone::Hand),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    board.p0_casts("Lightning Bolt", TargetRef::Player(P1));

    let bolt = board.id("Lightning Bolt");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![(to_p1, 3, vec![ended(bolt, 3, NONCOMBAT)], Some(false))]
        )]
    );
}

#[test]
fn the_display_fields_make_no_difference_to_rules_and_load_when_absent() {
    let event = |hits, is_combat| GameEvent::DamagePrevented {
        damage_batch_id: Default::default(),
        source_id: ObjectId(1),
        target: TargetRef::Player(P1),
        amount: 3,
        hits,
        is_combat,
    };
    let bare = event(Default::default(), Default::default());
    let mut json = serde_json::to_value(&bare).unwrap();
    assert!(json["data"].get("hits").is_none() && json["data"].get("is_combat").is_none());
    let old: GameEvent = serde_json::from_value(json.clone()).expect("an older event loads");
    assert_eq!(
        prevented(&[old]),
        vec![(TargetRef::Player(P1), 3, vec![], None)]
    );
    json["data"]["hits"] = serde_json::json!([{ "source_id": 1, "amount": 3 }]);
    json["data"]["is_combat"] = serde_json::json!(true);
    let full: GameEvent = serde_json::from_value(json.clone()).unwrap();

    assert_eq!(full, bare);
    assert_eq!(
        rules_projection(&full).unwrap(),
        rules_projection(&bare).unwrap()
    );
    // A list without `kind` and `ended`, as an older build wrote it, says nothing about
    // them and is written back as it was.
    assert_eq!(
        prevented(std::slice::from_ref(&full))[0].2,
        vec![(ObjectId(1), 3, None, None)]
    );
    assert_eq!(serde_json::to_value(&full).unwrap(), json);

    // `ended: 0` is a fact and is written; only unknown is left out.
    json["data"]["hits"] = serde_json::json!([
        { "source_id": 1, "amount": 3, "kind": "Combat", "ended": 0 }
    ]);
    let known: GameEvent = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(
        prevented(std::slice::from_ref(&known))[0].2,
        vec![partial(ObjectId(1), 3, COMBAT)]
    );
    assert_eq!(serde_json::to_value(&known).unwrap(), json);
    assert_eq!(
        rules_projection(&known).unwrap(),
        rules_projection(&bare).unwrap()
    );
}

/// CR 708.5: only its controller may look at a face-down attacker. A hit names it
/// by id alone, and the opponent's state does not say which card that is.
#[test]
fn a_face_down_attacker_is_named_by_id_and_stays_hidden() {
    let mut board = Board::new(&[
        (P0, "Soul Summons", Zone::Hand),
        (P0, "Serra Angel", Zone::Library),
        (P1, "Fog", Zone::Hand),
    ]);
    let summons = board.id("Soul Summons");
    board.runner.cast(summons).resolve();
    let attacker = board.id("Serra Angel");
    // The manifested card entered this turn; clearing the flag only saves a turn cycle.
    board
        .runner
        .state_mut()
        .objects
        .get_mut(&attacker)
        .expect("the manifested card")
        .summoning_sick = false;
    board.p1_casts("Fog", None);
    board.fight(&["Serra Angel"], &[], no_choice);

    let events: Vec<GameEvent> = board
        .responses
        .iter()
        .flat_map(|response| response.events.iter().cloned())
        .collect();
    let expected = vec![(
        TargetRef::Player(P1),
        2,
        vec![ended(attacker, 2, COMBAT)],
        Some(true),
    )];
    let card_as_seen_by = |viewer| {
        let seen = filter_state_for_viewer(board.runner.state(), viewer);
        serde_json::to_string(&seen.objects[&attacker]).unwrap()
    };
    for viewer in [P0, P1] {
        let seen = filter_events_for_viewer(&events, board.runner.state(), viewer);
        assert_eq!(prevented(&seen), expected);
    }
    assert!(card_as_seen_by(P0).contains("Serra Angel"));
    assert!(!card_as_seen_by(P1).contains("Serra Angel"));
}

/// A game of printed cards, played out to the end of the damage it is about.
struct Board {
    runner: GameRunner,
    cards: Vec<(&'static str, ObjectId)>,
    responses: Vec<Response>,
}

impl Board {
    /// Printed cards at P0's first main phase, with mana for the spells in hand.
    fn new(cards: &[(PlayerId, &'static str, Zone)]) -> Self {
        Self::build(GameScenario::new(), 2, cards, |_, _| {})
    }

    /// The same in a game of `players` players.
    fn new_n_player(players: u8, cards: &[(PlayerId, &'static str, Zone)]) -> Self {
        Self::build(
            GameScenario::new_n_player(players, 42),
            players,
            cards,
            |_, _| {},
        )
    }

    /// Cards and mana, with `setup` run on the staged state before the game starts.
    fn build(
        mut scenario: GameScenario,
        players: u8,
        cards: &[(PlayerId, &'static str, Zone)],
        setup: impl FnOnce(&mut GameScenario, &[(&'static str, ObjectId)]),
    ) -> Self {
        let db = shared_card_db().expect("the committed card fixture");
        scenario.at_phase(Phase::PreCombatMain);
        for index in 0..players {
            let mut pool = vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 4];
            for color in [
                ManaType::Green,
                ManaType::Green,
                ManaType::Green,
                ManaType::Red,
            ] {
                pool.push(ManaUnit::new(color, ObjectId(0), false, vec![]));
            }
            scenario.with_mana_pool(PlayerId(index), pool);
        }
        let cards: Vec<_> = cards
            .iter()
            .map(|&(player, name, zone)| (name, scenario.add_real_card(player, name, zone, db)))
            .collect();
        setup(&mut scenario, &cards);
        Self {
            runner: scenario.build(),
            cards,
            responses: Vec::new(),
        }
    }

    /// The first card of that name.
    fn id(&self, name: &str) -> ObjectId {
        self.ids(name).next().expect("a card of this board")
    }

    fn ids<'a>(&'a self, name: &'a str) -> impl Iterator<Item = ObjectId> + 'a {
        self.cards
            .iter()
            .filter(move |card| card.0 == name)
            .map(|card| card.1)
    }

    /// P0 passes, then P1 casts and resolves the first card of `name`.
    fn p1_casts(&mut self, name: &str, target: Option<TargetRef>) {
        let spell = self.id(name);
        self.p1_casts_card(spell, target);
    }

    /// P0 passes, then P1 casts and resolves `spell`, at `target` if it has one.
    fn p1_casts_card(&mut self, spell: ObjectId, target: Option<TargetRef>) {
        self.runner
            .act(GameAction::PassPriority)
            .expect("P0 passes");
        let cast = self.runner.cast(spell);
        match target {
            Some(TargetRef::Player(player)) => cast.target_player(player),
            Some(TargetRef::Object(object)) => cast.target_object(object),
            None => cast,
        }
        .resolve();
    }

    /// P0 casts the instant `name` in their main phase, at `target`.
    fn p0_casts(&mut self, name: &str, target: TargetRef) {
        let spell = self.id(name);
        match target {
            TargetRef::Object(object) => self.runner.cast(spell).target_object(object),
            TargetRef::Player(player) => self.runner.cast(spell).target_player(player),
        }
        .commit();
        for _ in 0..2 {
            let response = respond(&mut self.runner, GameAction::PassPriority);
            self.responses.push(response);
        }
    }

    /// Put Walking Ballista's damage ability on the stack without passing priority.
    fn queue_ballista_shot(&mut self, source: ObjectId, target: TargetRef) {
        let ability_index = self.runner.state().objects[&source]
            .abilities
            .iter()
            .position(|ability| matches!(ability.cost, Some(AbilityCost::RemoveCounter { .. })))
            .expect("the ability that removes a +1/+1 counter");
        respond(
            &mut self.runner,
            GameAction::ActivateAbility {
                source_id: source,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            },
        );
        respond(
            &mut self.runner,
            GameAction::ChooseTarget {
                target: Some(target),
            },
        );
    }

    /// Publish the response produced by an explicit pass with both seats on standing Auto Pass.
    fn pass_with_standing_auto_pass(&mut self) {
        for player in [P0, P1] {
            select_priority_passing_mode(
                self.runner.state_mut(),
                player,
                PriorityPassingMode::AutoPass,
            )
            .expect("the player enables standing Auto Pass");
        }
        let response = respond(&mut self.runner, GameAction::PassPriority);
        self.responses.push(response);
    }

    fn fight(
        &mut self,
        attackers: &[&str],
        blocks: &[(&str, &str)],
        answer: impl FnMut(&mut GameRunner) -> GameAction,
    ) {
        // A name given twice is two cards of that name.
        let nth = |names: &[&str], index: usize| {
            let earlier = names[..index].iter().filter(|n| **n == names[index]);
            self.ids(names[index])
                .nth(earlier.count())
                .expect("another such card")
        };
        let blockers: Vec<_> = blocks.iter().map(|block| block.0).collect();
        let blocks: Vec<_> = blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (nth(&blockers, index), self.id(block.1)))
            .collect();
        let attacks: Vec<_> = (0..attackers.len())
            .map(|index| (nth(attackers, index), AttackTarget::Player(P1)))
            .collect();
        self.fight_ids(&attacks, &blocks, answer);
    }

    /// Declare attacks by id and attack target; blocks as given.
    fn fight_ids(
        &mut self,
        attacks: &[(ObjectId, AttackTarget)],
        blocks: &[(ObjectId, ObjectId)],
        answer: impl FnMut(&mut GameRunner) -> GameAction,
    ) {
        self.responses = fight_answering(&mut self.runner, attacks, blocks, answer);
    }

    /// The responses that dealt or prevented damage.
    fn hits(&self) -> impl Iterator<Item = &Response> {
        self.responses.iter().filter(|response| {
            response.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::DamageDealt { .. } | GameEvent::DamagePrevented { .. }
                )
            })
        })
    }

    /// What each of those responses dealt and prevented.
    fn outcomes(&self) -> Vec<(Vec<Dealt>, Vec<Prevented>)> {
        self.hits()
            .map(|response| (dealt(&response.events), prevented(&response.events)))
            .collect()
    }

    /// The same responses as P1's client receives them, for the adapter fixture.
    fn wire(&self) -> serde_json::Value {
        let cards: BTreeMap<_, _> = self
            .cards
            .iter()
            .map(|(name, id)| (id.0.to_string(), name))
            .collect();
        let responses: Vec<_> = self
            .hits()
            .map(|response| {
                serde_json::json!({ "combat": response.combat, "events": response.seen })
            })
            .collect();
        serde_json::json!({ "viewer": P1, "cards": cards, "responses": responses })
    }
}

/// Source, recipient and amount of one hit.
type Dealt = (ObjectId, TargetRef, u32);

fn dealt(events: &[GameEvent]) -> Vec<Dealt> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

/// `chooser` applies first the one of two offered effects that `wanted` picks out.
#[track_caller]
fn apply_first(
    runner: &GameRunner,
    chooser: PlayerId,
    wanted: impl Fn(&ReplacementCandidateSummary) -> bool,
) -> GameAction {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a choice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, candidates.len()), (chooser, 2));
    let found: Vec<_> = (0..candidates.len())
        .filter(|&index| wanted(&candidates[index]))
        .collect();
    let [index] = found[..] else {
        panic!("expected one such effect, got {candidates:?}");
    };
    GameAction::ChooseReplacement { index }
}

/// A shield made by a resolved spell has no source on the battlefield to name, so its
/// candidate is known by its label.
fn is_mending_hands(candidate: &ReplacementCandidateSummary) -> bool {
    candidate
        .description
        .starts_with("Prevent damage with Mending Hands")
}

fn no_choice(runner: &mut GameRunner) -> GameAction {
    panic!("unexpected choice: {:?}", runner.state().waiting_for)
}

/// CR 616.1: the gain from Baneslayer Angel's lifelink waits for P0 to order Rhox
/// Faithmender and Leyline of Hope, between the hit and the shield's report.
fn lifelink_choice() -> Board {
    let mut board = Board::new(&[
        (P0, "Baneslayer Angel", Zone::Battlefield),
        (P0, "Rhox Faithmender", Zone::Battlefield),
        (P0, "Leyline of Hope", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let rhox = board.id("Rhox Faithmender");
    board.fight(&["Baneslayer Angel"], &[], |runner| {
        apply_first(runner, P0, |effect| effect.source_id == rhox)
    });
    board
}

#[test]
fn a_lifelink_choice_reports_the_hit_and_then_its_shield() {
    let board = lifelink_choice();
    let angel = board.id("Baneslayer Angel");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![
            (vec![(angel, to_p1.clone(), 1)], vec![]),
            (
                vec![],
                vec![(to_p1, 4, vec![partial(angel, 4, COMBAT)], Some(true))]
            ),
        ]
    );
    assert_eq!([board.runner.life(P0), board.runner.life(P1)], [23, 19]);
}

/// CR 615.7: P1 spends Mending Hands point by point, three on Hill Giant; the last falls
/// to Grizzly Bears, the only source left.
fn contested_shield() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    let mut points = 0;
    board.fight(&["Hill Giant", "Grizzly Bears"], &[], |runner| {
        points += 1;
        prevent_point_action(
            runner.state(),
            P1,
            None,
            TargetRef::Player(P1),
            &[giant, bears],
            giant,
        )
    });
    assert_eq!(points, 3);
    board
}

#[test]
fn a_shield_spent_point_by_point_ends_a_hit_once() {
    let board = contested_shield();
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, to_p1.clone(), 1)],
            vec![(
                to_p1,
                4,
                vec![ended(giant, 3, COMBAT), partial(bears, 1, COMBAT)],
                Some(true)
            )]
        )]
    );
}

/// CR 615.5: Safe Passage stops Grizzly Bears' combat damage and Comeuppance's own damage
/// to War Mammoth. The batch is saved and loaded while Rhox Faithmender's lifelink waits.
fn mixed_kinds() -> Board {
    let mut board = Board::new(&[
        (P0, "War Mammoth", Zone::Battlefield),
        (P0, "Rhox Faithmender", Zone::Battlefield),
        (P0, "Leyline of Hope", Zone::Battlefield),
        (P0, "Safe Passage", Zone::Hand),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Hill Giant", Zone::Battlefield),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    let passage = board.id("Safe Passage");
    board.runner.cast(passage).resolve();
    board.p1_casts("Comeuppance", None);
    let rhox = board.id("Rhox Faithmender");
    board.fight(
        &["War Mammoth", "Rhox Faithmender"],
        &[
            ("Grizzly Bears", "War Mammoth"),
            ("Hill Giant", "Rhox Faithmender"),
        ],
        |runner| {
            *runner = GameRunner::from_state(restore(&save(runner)).expect("the save loads"));
            apply_first(runner, P0, |effect| effect.source_id == rhox)
        },
    );
    board
}

#[test]
fn each_share_keeps_its_own_kind_through_a_saved_batch() {
    let board = mixed_kinds();
    let [mammoth, rhox, bears, giant, comeuppance] = [
        "War Mammoth",
        "Rhox Faithmender",
        "Grizzly Bears",
        "Hill Giant",
        "Comeuppance",
    ]
    .map(|name| board.id(name));
    let outcomes = board.outcomes();
    let [(before, none_yet), (after, reports)] = &outcomes[..] else {
        panic!("expected the hits, then the reports: {outcomes:?}");
    };
    // Reach: the damage no shield covers was dealt before the choice.
    assert_eq!(
        *before,
        vec![
            (mammoth, TargetRef::Object(bears), 2),
            (rhox, TargetRef::Object(giant), 1),
        ]
    );
    assert_eq!((none_yet.len(), after.len()), (0, 0));
    let mut reports = reports.clone();
    reports.sort_by_key(|report| report.0.clone());
    let mut expected = vec![
        (
            TargetRef::Player(P1),
            1,
            vec![ended(mammoth, 1, COMBAT)],
            Some(true),
        ),
        (
            TargetRef::Object(mammoth),
            3,
            vec![ended(bears, 2, COMBAT), ended(comeuppance, 1, NONCOMBAT)],
            None,
        ),
        (
            TargetRef::Object(rhox),
            3,
            vec![ended(giant, 3, COMBAT)],
            Some(true),
        ),
    ];
    expected.sort_by_key(|report| report.0.clone());
    assert_eq!(reports, expected);
}

/// CR 614.9: Palisade Giant takes both of Colossal Dreadmaw's hits, the 2 meant for
/// Grizzly Bears and the 4 meant for P1. Mending Hands stops one of them and part of the
/// other; what is left is dealt as one hit, so the shield ended none.
fn two_hits_one_ended() -> Board {
    let mut board = Board::new(&[
        (P0, "Colossal Dreadmaw", Zone::Battlefield),
        (P1, "Palisade Giant", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    let giant = TargetRef::Object(board.id("Palisade Giant"));
    board.p1_casts("Mending Hands", Some(giant));
    board.fight(
        &["Colossal Dreadmaw"],
        &[("Grizzly Bears", "Colossal Dreadmaw")],
        no_choice,
    );
    board
}

#[test]
fn portions_that_meet_as_one_dealt_hit_did_not_end() {
    let board = two_hits_one_ended();
    let [dreadmaw, giant, bears] =
        ["Colossal Dreadmaw", "Palisade Giant", "Grizzly Bears"].map(|name| board.id(name));
    let to_giant = TargetRef::Object(giant);
    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one response");
    };
    let mut dealt = dealt.clone();
    dealt.sort();
    let mut expected = vec![
        (dreadmaw, to_giant.clone(), 2),
        (bears, TargetRef::Object(dreadmaw), 2),
    ];
    expected.sort();
    assert_eq!(dealt, expected);
    assert_eq!(
        *reports,
        vec![(to_giant, 4, vec![partial(dreadmaw, 4, COMBAT)], Some(true))]
    );
}

/// The same with Baneslayer Angel's 2 and 3, meant for two Serra Angels. Her lifelink
/// waits for P0's choice, so the hit and the report come in different responses.
fn redirected_lifelink() -> Board {
    let mut board = Board::new(&[
        (P0, "Baneslayer Angel", Zone::Battlefield),
        (P0, "Rhox Faithmender", Zone::Battlefield),
        (P0, "Leyline of Hope", Zone::Battlefield),
        (P1, "Palisade Giant", Zone::Battlefield),
        (P1, "Serra Angel", Zone::Battlefield),
        (P1, "Serra Angel", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    let giant = TargetRef::Object(board.id("Palisade Giant"));
    board.p1_casts("Mending Hands", Some(giant));
    let rhox = board.id("Rhox Faithmender");
    board.fight(
        &["Baneslayer Angel"],
        &[
            ("Serra Angel", "Baneslayer Angel"),
            ("Serra Angel", "Baneslayer Angel"),
        ],
        |runner| apply_first(runner, P0, |effect| effect.source_id == rhox),
    );
    board
}

#[test]
fn a_hit_dealt_before_a_choice_is_not_reported_as_ended_after_it() {
    let board = redirected_lifelink();
    let [baneslayer, giant] = ["Baneslayer Angel", "Palisade Giant"].map(|name| board.id(name));
    let to_giant = TargetRef::Object(giant);
    let back = board
        .ids("Serra Angel")
        .map(|serra| (serra, TargetRef::Object(baneslayer), 4))
        .collect();
    assert_eq!(
        board.outcomes(),
        vec![
            (vec![(baneslayer, to_giant.clone(), 1)], vec![]),
            (
                vec![],
                vec![(
                    to_giant,
                    4,
                    vec![partial(baneslayer, 4, COMBAT)],
                    Some(true)
                )]
            ),
            // CR 510.4: without first strike, the Serra Angels hit in the second step.
            (back, vec![]),
        ]
    );
}

/// CR 615.7: P1 spends Mending Hands on 1 of Child of Night's 2 and all 3 of Hill
/// Giant's. Child of Night's lifelink then waits for P0's choice.
fn paused_leftover() -> Board {
    let mut board = Board::new(&[
        (P0, "Child of Night", Zone::Battlefield),
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Rhox Faithmender", Zone::Battlefield),
        (P0, "Leyline of Hope", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let [child, giant, rhox] =
        ["Child of Night", "Hill Giant", "Rhox Faithmender"].map(|name| board.id(name));
    let mut points = 0;
    board.fight(&["Child of Night", "Hill Giant"], &[], |runner| {
        if points == 4 {
            return apply_first(runner, P0, |effect| effect.source_id == rhox);
        }
        points += 1;
        prevent_point_action(
            runner.state(),
            P1,
            None,
            TargetRef::Player(P1),
            &[child, giant],
            if points == 1 { child } else { giant },
        )
    });
    board
}

#[test]
fn a_paused_report_keeps_the_ended_hit_beside_the_leftover() {
    let board = paused_leftover();
    let [child, giant] = ["Child of Night", "Hill Giant"].map(|name| board.id(name));
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![
            (vec![(child, to_p1.clone(), 1)], vec![]),
            (
                vec![],
                vec![(
                    to_p1,
                    4,
                    vec![partial(child, 1, COMBAT), ended(giant, 3, COMBAT)],
                    Some(true)
                )]
            ),
        ]
    );
}

/// CR 615.5: Comeuppance deals back what it prevented, before the step's report.
fn comeuppance_alone() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    board.p1_casts("Comeuppance", None);
    board.fight(&["Hill Giant"], &[], no_choice);
    board
}

/// The same, with P0's Safe Passage stopping what Comeuppance deals back.
fn passage_then_comeuppance() -> Board {
    let mut board = Board::new(&[
        (P0, "War Mammoth", Zone::Battlefield),
        (P0, "Safe Passage", Zone::Hand),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    let passage = board.id("Safe Passage");
    board.runner.cast(passage).resolve();
    board.p1_casts("Comeuppance", None);
    board.fight(&["War Mammoth"], &[], no_choice);
    board
}

#[test]
fn comeuppance_ends_the_attackers_hit_whatever_becomes_of_its_own() {
    let board = comeuppance_alone();
    let [giant, comeuppance] = ["Hill Giant", "Comeuppance"].map(|name| board.id(name));
    let stopped = |attacker| {
        (
            TargetRef::Player(P1),
            3,
            vec![ended(attacker, 3, COMBAT)],
            Some(true),
        )
    };
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(comeuppance, TargetRef::Object(giant), 3)],
            vec![stopped(giant)]
        )]
    );
    let (mut combat_batch, mut rider_batch) = (None, None);
    for response in board.hits() {
        for event in &response.seen {
            match event {
                GameEvent::DamagePrevented {
                    damage_batch_id, ..
                } => {
                    combat_batch = *damage_batch_id.get();
                }
                GameEvent::DamageDealt {
                    source_id,
                    damage_batch_id,
                    ..
                } if *source_id == comeuppance => {
                    rider_batch = *damage_batch_id.get();
                }
                _ => {}
            }
        }
    }
    assert!(combat_batch.is_some() && rider_batch.is_some());
    assert_ne!(combat_batch, rider_batch);

    let board = passage_then_comeuppance();
    let [mammoth, comeuppance] = ["War Mammoth", "Comeuppance"].map(|name| board.id(name));
    let reflected = (
        TargetRef::Object(mammoth),
        3,
        vec![ended(comeuppance, 3, NONCOMBAT)],
        Some(false),
    );
    assert_eq!(
        board.outcomes(),
        vec![(vec![], vec![reflected, stopped(mammoth)])]
    );
}

/// Comeuppance beside a blocked attacker, whose hits it doesn't stop.
fn comeuppance_mixed() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "War Mammoth", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    board.p1_casts("Comeuppance", None);
    board.fight(
        &["Hill Giant", "War Mammoth"],
        &[("Grizzly Bears", "Hill Giant")],
        no_choice,
    );
    board
}

#[test]
fn comeuppance_leaves_a_blocked_attackers_hits_alone() {
    let board = comeuppance_mixed();
    let [giant, mammoth, bears, comeuppance] =
        ["Hill Giant", "War Mammoth", "Grizzly Bears", "Comeuppance"].map(|name| board.id(name));
    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one response");
    };
    let mut dealt = dealt.clone();
    dealt.sort();
    let mut expected = vec![
        (comeuppance, TargetRef::Object(mammoth), 3),
        (giant, TargetRef::Object(bears), 3),
        (bears, TargetRef::Object(giant), 2),
    ];
    expected.sort();
    assert_eq!(dealt, expected);
    assert_eq!(
        *reports,
        vec![(
            TargetRef::Player(P1),
            3,
            vec![ended(mammoth, 3, COMBAT)],
            Some(true)
        )]
    );
}

/// Fog over thirteen attackers, the third of them blocked.
fn fog_swarm() -> Board {
    let mut cards = vec![(P0, "Llanowar Elves", Zone::Battlefield); 12];
    cards.extend([
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Fog", Zone::Hand),
    ]);
    let mut board = Board::new(&cards);
    board.p1_casts("Fog", None);
    let mut attackers = vec!["Llanowar Elves"; 12];
    attackers.insert(2, "Hill Giant");
    board.fight(&attackers, &[("Grizzly Bears", "Hill Giant")], no_choice);
    board
}

#[test]
fn fog_over_a_swarm_ends_every_hit_the_blocked_one_too() {
    let board = fog_swarm();
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    let elves: Vec<_> = board
        .ids("Llanowar Elves")
        .map(|elf| ended(elf, 1, COMBAT))
        .collect();
    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one response");
    };
    assert_eq!((dealt.len(), elves.len()), (0, 12));
    let mut reports = reports.clone();
    reports.sort_by_key(|report| report.1);
    assert_eq!(
        reports,
        vec![
            (
                TargetRef::Object(giant),
                2,
                vec![ended(bears, 2, COMBAT)],
                Some(true)
            ),
            (
                TargetRef::Object(bears),
                3,
                vec![ended(giant, 3, COMBAT)],
                Some(true)
            ),
            (TargetRef::Player(P1), 12, elves, Some(true)),
        ]
    );
}

/// CR 616.1: P1 lets Mending Hands take 4 of Craw Wurm's 6, and Fog stops the rest.
fn rest_then_fog() -> Board {
    hands_and_fog(["Mending Hands", "Fog"])
}

fn fog_then_rest() -> Board {
    hands_and_fog(["Fog", "Mending Hands"])
}

fn hands_and_fog(casts: [&'static str; 2]) -> Board {
    let mut board = Board::new(&[
        (P0, "Craw Wurm", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
        (P1, "Fog", Zone::Hand),
    ]);
    for name in casts {
        let target = (name == "Mending Hands").then_some(TargetRef::Player(P1));
        board.p1_casts(name, target);
    }
    board.fight(&["Craw Wurm"], &[], |runner| {
        apply_first(runner, P1, is_mending_hands)
    });
    board
}

#[test]
fn of_two_shields_only_the_one_that_stops_the_rest_ends_the_hit() {
    for (board, hands_first) in [(rest_then_fog(), true), (fog_then_rest(), false)] {
        let wurm = board.id("Craw Wurm");
        let report = |amount, share| (TargetRef::Player(P1), amount, vec![share], Some(true));
        let mut reports = vec![
            report(4, partial(wurm, 4, COMBAT)),
            report(2, ended(wurm, 2, COMBAT)),
        ];
        // The reports follow the order the shields were made in.
        if !hands_first {
            reports.reverse();
        }
        assert_eq!(board.outcomes(), vec![(vec![], reports)]);
        assert_eq!(board.runner.life(P1), 20);
    }
}

/// CR 616.1: P1 lets Mending Hands take 4 of Craw Wurm's 6 before Furnace of Rath
/// doubles what is left.
fn doubled_rest() -> Board {
    let mut board = Board::new(&[
        (P0, "Craw Wurm", Zone::Battlefield),
        (P0, "Furnace of Rath", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    board.fight(&["Craw Wurm"], &[], |runner| {
        apply_first(runner, P1, is_mending_hands)
    });
    board
}

#[test]
fn a_rest_that_is_doubled_is_not_an_ended_hit() {
    let board = doubled_rest();
    let wurm = board.id("Craw Wurm");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(wurm, to_p1.clone(), 4)],
            vec![(to_p1, 4, vec![partial(wurm, 4, COMBAT)], Some(true))]
        )]
    );
    assert_eq!(board.runner.life(P1), 16);
}

/// P0 casts Shock at P1, who has cast `shield` on themselves.
fn shock_into(shield: &'static str) -> Board {
    let mut board = Board::new(&[(P0, "Shock", Zone::Hand), (P1, shield, Zone::Hand)]);
    board.p1_casts(shield, Some(TargetRef::Player(P1)));
    board.p0_casts("Shock", TargetRef::Player(P1));
    board
}

#[test]
fn a_spell_hit_says_whether_the_shield_ended_it() {
    let to_p1 = TargetRef::Player(P1);
    let board = shock_into("Heal");
    let shock = board.id("Shock");
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(shock, to_p1.clone(), 1)],
            vec![(
                to_p1.clone(),
                1,
                vec![partial(shock, 1, NONCOMBAT)],
                Some(false)
            )]
        )]
    );

    let board = shock_into("Mending Hands");
    let shock = board.id("Shock");
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![(to_p1, 2, vec![ended(shock, 2, NONCOMBAT)], Some(false))]
        )]
    );
}

/// CR 615.1a: Temple Altisaur's "prevent all but 1" leaves 1 of P0's Lightning Bolt on
/// P1's other Dinosaur.
#[test]
fn temple_altisaur_leaves_one_of_a_bolts_damage() {
    let mut board = Board::new(&[
        (P1, "Temple Altisaur", Zone::Battlefield),
        (P1, "Colossal Dreadmaw", Zone::Battlefield),
        (P0, "Lightning Bolt", Zone::Hand),
    ]);
    let [dreadmaw, bolt] = ["Colossal Dreadmaw", "Lightning Bolt"].map(|name| board.id(name));
    let to_dreadmaw = TargetRef::Object(dreadmaw);
    board.p0_casts("Lightning Bolt", to_dreadmaw.clone());

    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bolt, to_dreadmaw.clone(), 1)],
            vec![(
                to_dreadmaw,
                2,
                vec![partial(bolt, 2, NONCOMBAT)],
                Some(false)
            )]
        )]
    );
}

/// CR 615.1a: in combat Temple Altisaur leaves 1 of Hill Giant's 3 damage on the
/// blocking Colossal Dreadmaw; the Dreadmaw's own 6 are dealt.
fn altisaur_defends() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Temple Altisaur", Zone::Battlefield),
        (P1, "Colossal Dreadmaw", Zone::Battlefield),
    ]);
    board.fight(
        &["Hill Giant"],
        &[("Colossal Dreadmaw", "Hill Giant")],
        no_choice,
    );
    board
}

#[test]
fn temple_altisaur_leaves_one_of_combat_damage_and_the_blocker_still_hits() {
    let board = altisaur_defends();
    let [giant, dreadmaw] = ["Hill Giant", "Colossal Dreadmaw"].map(|name| board.id(name));

    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one combat damage response");
    };
    let mut dealt = dealt.clone();
    dealt.sort();
    let mut expected = vec![
        (giant, TargetRef::Object(dreadmaw), 1),
        (dreadmaw, TargetRef::Object(giant), 6),
    ];
    expected.sort();
    assert_eq!(dealt, expected);
    assert_eq!(
        *reports,
        vec![(
            TargetRef::Object(dreadmaw),
            2,
            vec![partial(giant, 2, COMBAT)],
            Some(true)
        )]
    );
}

/// CR 615.8: Awe Strike ends P0's unblocked Hill Giant's combat damage and gains P1
/// that much life.
#[test]
fn awe_strike_ends_an_attackers_combat_damage_and_gains_that_much_life() {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let giant = board.id("Hill Giant");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(giant)));
    board.fight(&["Hill Giant"], &[], no_choice);

    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![(to_p1, 3, vec![ended(giant, 3, COMBAT)], Some(true))]
        )]
    );
    assert_eq!([board.runner.life(P0), board.runner.life(P1)], [20, 23]);
}

/// CR 702.16e: White Knight's protection from black prevents the 2 combat damage of a
/// Bloodletter that survived its first strike.
#[test]
fn protection_from_black_prevents_bloodletters_two_combat_damage() {
    let mut board = Board::new(&[
        (P0, "Bloodletter", Zone::Battlefield),
        (P1, "White Knight", Zone::Battlefield),
    ]);
    let [bloodletter, knight] = ["Bloodletter", "White Knight"].map(|name| board.id(name));
    board.fight(
        &["Bloodletter"],
        &[("White Knight", "Bloodletter")],
        no_choice,
    );

    assert_eq!(
        board.outcomes(),
        vec![
            (vec![(knight, TargetRef::Object(bloodletter), 2)], vec![]),
            (
                vec![],
                vec![(
                    TargetRef::Object(knight),
                    2,
                    vec![ended(bloodletter, 2, COMBAT)],
                    Some(true)
                )]
            ),
        ]
    );
}

/// CR 615.10: Urza's Armor prevents 1 of each simultaneous hit, in one report: Grizzly
/// Bears still deals 1, Llanowar Elves nothing.
#[test]
fn urzas_armor_prevents_one_of_each_unblocked_attackers_damage() {
    let mut board = Board::new(&[
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
    ]);
    let [bears, elves] = ["Grizzly Bears", "Llanowar Elves"].map(|name| board.id(name));
    board.fight(&["Grizzly Bears", "Llanowar Elves"], &[], no_choice);

    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, to_p1.clone(), 1)],
            vec![(
                to_p1,
                2,
                vec![partial(bears, 1, COMBAT), ended(elves, 1, COMBAT)],
                Some(true)
            )]
        )]
    );
    assert_eq!(board.runner.life(P1), 19);
}

/// CR 615.10 + CR 614.9: P1's Palisade Giant takes Steam Blast's hits on P1, on its two
/// companions and on itself, 2 each. With three creatures, Shield of the Avatar prevents 3 of
/// those 8 together: it ends one hit and leaves 1 of the next, which counts by its own rest.
#[test]
fn a_shield_ends_one_of_several_hits_and_part_of_the_next() {
    let mut board = Board::new(&[
        (P0, "Steam Blast", Zone::Hand),
        (P1, "Palisade Giant", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Hill Giant", Zone::Battlefield),
        (P1, "Shield of the Avatar", Zone::Battlefield),
    ]);
    let [blast, giant, shield] =
        ["Steam Blast", "Palisade Giant", "Shield of the Avatar"].map(|name| board.id(name));
    attach_to(board.runner.state_mut(), shield, giant);
    board.runner.cast(blast).commit();
    for _ in 0..2 {
        let response = respond(&mut board.runner, GameAction::PassPriority);
        board.responses.push(response);
    }

    let to_giant = TargetRef::Object(giant);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![
                (blast, TargetRef::Player(P0), 2),
                (blast, to_giant.clone(), 5)
            ],
            vec![(to_giant, 3, vec![ended(blast, 3, NONCOMBAT)], Some(false))]
        )]
    );
}

/// CR 615.1a: Temple Altisaur leaves 1 of the blocker's 3 damage on an attacking
/// Colossal Dreadmaw; the Dreadmaw's trample damage is dealt in full.
fn altisaur_attacks() -> Board {
    let mut board = Board::new(&[
        (P0, "Temple Altisaur", Zone::Battlefield),
        (P0, "Colossal Dreadmaw", Zone::Battlefield),
        (P1, "Hill Giant", Zone::Battlefield),
    ]);
    board.fight(
        &["Colossal Dreadmaw"],
        &[("Hill Giant", "Colossal Dreadmaw")],
        no_choice,
    );
    board
}

#[test]
fn temple_altisaur_leaves_one_of_the_blockers_damage_to_an_attacking_dreadmaw() {
    let board = altisaur_attacks();
    let [dreadmaw, giant] = ["Colossal Dreadmaw", "Hill Giant"].map(|name| board.id(name));
    let dealt = vec![
        (giant, TargetRef::Object(dreadmaw), 1),
        (dreadmaw, TargetRef::Object(giant), 3),
        (dreadmaw, TargetRef::Player(P1), 3),
    ];
    assert_eq!(
        board.outcomes(),
        vec![(
            dealt,
            vec![(
                TargetRef::Object(dreadmaw),
                2,
                vec![partial(giant, 2, COMBAT)],
                Some(true)
            )]
        )]
    );
    assert_eq!(board.runner.life(P1), 17);
}

/// Mirran Crusader faces two Urza's Armors in each of its two damage steps.
fn crusader_armors() -> Board {
    let mut board = Board::new(&[
        (P0, "Mirran Crusader", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
    ]);
    board.fight(&["Mirran Crusader"], &[], no_choice);
    board
}

#[test]
fn two_armors_split_each_of_a_double_strikers_steps() {
    let board = crusader_armors();
    let crusader = board.id("Mirran Crusader");
    let to_p1 = TargetRef::Player(P1);
    let step: (Vec<Dealt>, Vec<Prevented>) = (
        vec![],
        vec![
            (
                to_p1.clone(),
                1,
                vec![ended(crusader, 1, COMBAT)],
                Some(true),
            ),
            (
                to_p1.clone(),
                1,
                vec![partial(crusader, 1, COMBAT)],
                Some(true),
            ),
        ],
    );
    assert_eq!(board.outcomes(), vec![step.clone(), step]);
    assert_eq!(board.runner.life(P1), 20);
}

/// Twelve Mirran Crusaders, enough for the client to show each step as one flurry.
fn crusader_swarm() -> Board {
    let mut cards = vec![(P0, "Mirran Crusader", Zone::Battlefield); 12];
    cards.extend([(P1, "Urza's Armor", Zone::Battlefield); 2]);
    let mut board = Board::new(&cards);
    board.fight(&["Mirran Crusader"; 12], &[], no_choice);
    board
}

#[test]
fn two_armors_stop_both_steps_of_a_double_strike_swarm() {
    let board = crusader_swarm();
    let outcomes = board.outcomes();
    assert_eq!(outcomes.len(), 2);
    for (dealt, reports) in outcomes {
        assert!(dealt.is_empty());
        let amounts: Vec<_> = reports.iter().map(|report| report.1).collect();
        assert_eq!(amounts, [12, 12]);
    }
    assert_eq!(board.runner.life(P1), 20);
}

/// Fog over a swarm in which the one blocked attacker tramples over to P1.
fn fog_trampler_in_swarm() -> Board {
    let mut cards = vec![(P0, "Llanowar Elves", Zone::Battlefield); 12];
    cards.extend([
        (P0, "War Mammoth", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Fog", Zone::Hand),
    ]);
    let mut board = Board::new(&cards);
    board.p1_casts("Fog", None);
    let mut attackers = vec!["Llanowar Elves"; 12];
    attackers.push("War Mammoth");
    board.fight(&attackers, &[("Grizzly Bears", "War Mammoth")], no_choice);
    board
}

#[test]
fn fog_reports_a_swarm_and_a_trampler_together() {
    let board = fog_trampler_in_swarm();
    let outcomes = board.outcomes();
    let [(dealt, reports)] = &outcomes[..] else {
        panic!("expected one combat damage response");
    };
    assert!(dealt.is_empty());
    let on_player = reports
        .iter()
        .find(|report| report.0 == TargetRef::Player(P1))
        .expect("a report on P1");
    assert_eq!((on_player.1, on_player.2.len()), (13, 13));
}

/// Two Heals stop White Knight's first strike, point by point; Mending Hands then
/// takes 4 of Craw Wurm's regular damage.
fn knight_then_wurm() -> Board {
    let mut board = Board::new(&[
        (P0, "White Knight", Zone::Battlefield),
        (P0, "Craw Wurm", Zone::Battlefield),
        (P1, "Heal", Zone::Hand),
        (P1, "Heal", Zone::Hand),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    let spells: Vec<_> = board
        .ids("Heal")
        .chain(board.ids("Mending Hands"))
        .collect();
    for spell in spells {
        board.p1_casts_card(spell, Some(TargetRef::Player(P1)));
    }
    board.fight(&["White Knight", "Craw Wurm"], &[], |runner| {
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!("expected a choice, got {:?}", runner.state().waiting_for);
        };
        assert_eq!(*player, P1);
        let index = candidates
            .iter()
            .position(|candidate| !is_mending_hands(candidate))
            .expect("a Heal");
        GameAction::ChooseReplacement { index }
    });
    board
}

#[test]
fn heals_stop_the_first_striker_and_mending_hands_meets_the_wurm() {
    let board = knight_then_wurm();
    let [knight, wurm] = ["White Knight", "Craw Wurm"].map(|name| board.id(name));
    let to_p1 = TargetRef::Player(P1);
    let report = |amount, share| (to_p1.clone(), amount, vec![share], Some(true));
    assert_eq!(
        board.outcomes(),
        vec![
            (
                vec![],
                vec![
                    report(1, partial(knight, 1, COMBAT)),
                    report(1, ended(knight, 1, COMBAT)),
                ]
            ),
            (
                vec![(wurm, to_p1.clone(), 2)],
                vec![report(4, partial(wurm, 4, COMBAT))]
            ),
        ]
    );
    assert_eq!(board.runner.life(P1), 18);
}

/// Five Llanowar Elves against one Urza's Armor.
fn elves_armor() -> Board {
    let mut board = Board::new(&[
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
    ]);
    board.fight(&["Llanowar Elves"; 5], &[], no_choice);
    board
}

#[test]
fn one_armor_ends_each_of_five_elves_hits() {
    let board = elves_armor();
    let elves: Vec<_> = board
        .ids("Llanowar Elves")
        .map(|elf| ended(elf, 1, COMBAT))
        .collect();
    assert_eq!(
        board.outcomes(),
        vec![(vec![], vec![(TargetRef::Player(P1), 5, elves, Some(true))])]
    );
    assert_eq!(board.runner.life(P1), 20);
}

/// Three Grizzly Bears against two Urza's Armors.
fn bears_armors() -> Board {
    let mut board = Board::new(&[
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
    ]);
    board.fight(&["Grizzly Bears"; 3], &[], no_choice);
    board
}

#[test]
fn two_armors_end_each_of_three_bears_hits() {
    let board = bears_armors();
    let bears: Vec<_> = board.ids("Grizzly Bears").collect();
    let to_p1 = TargetRef::Player(P1);
    let first: Vec<Share> = bears.iter().map(|&bear| partial(bear, 1, COMBAT)).collect();
    let second: Vec<Share> = bears.iter().map(|&bear| ended(bear, 1, COMBAT)).collect();
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![
                (to_p1.clone(), 3, first, Some(true)),
                (to_p1, 3, second, Some(true)),
            ]
        )]
    );
    assert_eq!(board.runner.life(P1), 20);
}

/// CR 615.8: Awe Strike on the attacker stops its damage to the blocker.
fn awe_strike_exchange() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let giant = board.id("Hill Giant");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(giant)));
    board.fight(
        &["Hill Giant"],
        &[("Grizzly Bears", "Hill Giant")],
        no_choice,
    );
    board
}

#[test]
fn awe_strike_on_an_attacker_saves_the_blocker() {
    let board = awe_strike_exchange();
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, TargetRef::Object(giant), 2)],
            vec![(
                TargetRef::Object(bears),
                3,
                vec![ended(giant, 3, COMBAT)],
                Some(true)
            )]
        )]
    );
    assert_eq!(board.runner.life(P1), 23);
}

/// Awe Strike on the blocker stops its damage, leaving the unblocked Elf's hit.
fn awe_strike_blocker() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P1, "War Mammoth", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let mammoth = board.id("War Mammoth");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(mammoth)));
    board.fight(
        &["Hill Giant", "Llanowar Elves"],
        &[("War Mammoth", "Hill Giant")],
        no_choice,
    );
    board
}

#[test]
fn awe_strike_on_a_blocker_stops_its_damage_to_the_attacker() {
    let board = awe_strike_blocker();
    let [giant, elves, mammoth] =
        ["Hill Giant", "Llanowar Elves", "War Mammoth"].map(|name| board.id(name));
    let mut dealt = vec![
        (giant, TargetRef::Object(mammoth), 3),
        (elves, TargetRef::Player(P1), 1),
    ];
    dealt.sort();
    assert_eq!(
        board.outcomes(),
        vec![(
            dealt,
            vec![(
                TargetRef::Object(giant),
                3,
                vec![ended(mammoth, 3, COMBAT)],
                Some(true)
            )]
        )]
    );
    assert_eq!(board.runner.life(P1), 22);
}

/// Awe Strike on a blocked War Mammoth stops both of its simultaneous portions.
fn awe_strike_two_blockers() -> Board {
    let mut board = Board::new(&[
        (P0, "War Mammoth", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let mammoth = board.id("War Mammoth");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(mammoth)));
    board.fight(
        &["War Mammoth"],
        &[
            ("Grizzly Bears", "War Mammoth"),
            ("Grizzly Bears", "War Mammoth"),
        ],
        no_choice,
    );
    board
}

#[test]
fn awe_strike_stops_both_shared_portions_of_a_blocked_attacker() {
    let board = awe_strike_two_blockers();
    let bears: Vec<_> = board.ids("Grizzly Bears").collect();
    let [first, second] = [bears[0], bears[1]];
    let mammoth = board.id("War Mammoth");
    let mut dealt = vec![
        (first, TargetRef::Object(mammoth), 2),
        (second, TargetRef::Object(mammoth), 2),
    ];
    dealt.sort();
    assert_eq!(
        board.outcomes(),
        vec![(
            dealt,
            vec![
                (
                    TargetRef::Object(first),
                    1,
                    vec![ended(mammoth, 1, COMBAT)],
                    Some(true)
                ),
                (
                    TargetRef::Object(second),
                    2,
                    vec![ended(mammoth, 2, COMBAT)],
                    Some(true)
                ),
            ]
        )]
    );
    assert_eq!(board.runner.life(P1), 23);
}

/// Awe Strike on a first striker stops its first-strike damage; the blocker's
/// regular damage still gets through.
fn awe_strike_first_striker() -> Board {
    let mut board = Board::new(&[
        (P0, "White Knight", Zone::Battlefield),
        (P1, "Hill Giant", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let knight = board.id("White Knight");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(knight)));
    board.fight(
        &["White Knight"],
        &[("Hill Giant", "White Knight")],
        no_choice,
    );
    board
}

#[test]
fn awe_strike_stops_a_first_striker_and_not_the_blockers_damage() {
    let board = awe_strike_first_striker();
    let [knight, giant] = ["White Knight", "Hill Giant"].map(|name| board.id(name));
    assert_eq!(
        board.outcomes(),
        vec![
            (
                vec![],
                vec![(
                    TargetRef::Object(giant),
                    2,
                    vec![ended(knight, 2, COMBAT)],
                    Some(true)
                )]
            ),
            (vec![(giant, TargetRef::Object(knight), 3)], vec![]),
        ]
    );
    assert_eq!(board.runner.life(P1), 22);
}

/// Awe Strike on a double striker stops its first step only.
fn awe_strike_crusader() -> Board {
    let mut board = Board::new(&[
        (P0, "Mirran Crusader", Zone::Battlefield),
        (P1, "Hill Giant", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let crusader = board.id("Mirran Crusader");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(crusader)));
    board.fight(
        &["Mirran Crusader"],
        &[("Hill Giant", "Mirran Crusader")],
        no_choice,
    );
    board
}

#[test]
fn awe_strike_stops_only_the_first_step_of_a_double_striker() {
    let board = awe_strike_crusader();
    let [crusader, giant] = ["Mirran Crusader", "Hill Giant"].map(|name| board.id(name));
    let dealt = vec![
        (giant, TargetRef::Object(crusader), 3),
        (crusader, TargetRef::Object(giant), 2),
    ];
    assert_eq!(
        board.outcomes(),
        vec![
            (
                vec![],
                vec![(
                    TargetRef::Object(giant),
                    2,
                    vec![ended(crusader, 2, COMBAT)],
                    Some(true)
                )]
            ),
            (dealt, vec![]),
        ]
    );
    assert_eq!(board.runner.life(P1), 22);
}

/// Hill Giant declared before Grizzly Bears, both under Fog.
fn fog_two_attackers() -> Board {
    let mut board = Board::new(&[
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Fog", Zone::Hand),
    ]);
    board.p1_casts("Fog", None);
    board.fight(&["Hill Giant", "Grizzly Bears"], &[], no_choice);
    board
}

#[test]
fn fog_reports_attackers_by_source_id_whatever_the_attack_order() {
    let board = fog_two_attackers();
    let [bears, giant] = ["Grizzly Bears", "Hill Giant"].map(|name| board.id(name));
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![(
                TargetRef::Player(P1),
                5,
                vec![ended(bears, 2, COMBAT), ended(giant, 3, COMBAT)],
                Some(true)
            )]
        )]
    );
}

/// Fog stops the unblocked Hill Giant, the blocked War Mammoth's two portions
/// and the Grizzly Bears' hit on it, reported per recipient.
fn fog_two_targets() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "War Mammoth", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Fog", Zone::Hand),
    ]);
    board.p1_casts("Fog", None);
    board.fight(
        &["Hill Giant", "War Mammoth"],
        &[("Grizzly Bears", "War Mammoth")],
        no_choice,
    );
    board
}

#[test]
fn fog_reports_each_recipient_of_a_blocked_trampler() {
    let board = fog_two_targets();
    let [giant, mammoth, bears] =
        ["Hill Giant", "War Mammoth", "Grizzly Bears"].map(|name| board.id(name));
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![
                (
                    TargetRef::Object(mammoth),
                    2,
                    vec![ended(bears, 2, COMBAT)],
                    Some(true)
                ),
                (
                    TargetRef::Object(bears),
                    2,
                    vec![ended(mammoth, 2, COMBAT)],
                    Some(true)
                ),
                (
                    TargetRef::Player(P1),
                    4,
                    vec![ended(giant, 3, COMBAT), ended(mammoth, 1, COMBAT)],
                    Some(true)
                ),
            ]
        )]
    );
    assert_eq!(board.runner.life(P1), 20);
}

/// CR 615.7: Mending Hands on P1 spends one point on each of four Llanowar Elves.
fn elves_mending_hands() -> Board {
    let mut board = Board::new(&[
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let elves: Vec<_> = board.ids("Llanowar Elves").collect();
    let mut remaining = elves.as_slice();
    board.fight(&["Llanowar Elves"; 12], &[], |runner| {
        let action = prevent_point_action(
            runner.state(),
            P1,
            None,
            TargetRef::Player(P1),
            remaining,
            remaining[0],
        );
        remaining = &remaining[1..];
        action
    });
    assert_eq!(remaining.len(), 8);
    board
}

#[test]
fn mending_hands_spends_four_points_on_elves() {
    let board = elves_mending_hands();
    let elves: Vec<_> = board.ids("Llanowar Elves").collect();
    let to_p1 = TargetRef::Player(P1);
    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one combat damage response");
    };
    let mut dealt = dealt.clone();
    dealt.sort();
    let mut expected: Vec<_> = elves[4..]
        .iter()
        .map(|&elf| (elf, to_p1.clone(), 1))
        .collect();
    expected.sort();
    assert_eq!(dealt, expected);
    let shares: Vec<_> = elves[..4]
        .iter()
        .map(|&elf| ended(elf, 1, COMBAT))
        .collect();
    assert_eq!(*reports, vec![(to_p1, 4, shares, Some(true))]);
    assert_eq!(board.runner.life(P1), 12);
}

/// P1 orders Urza's Armor before Awe Strike on a Baneslayer Angel: armor 1,
/// Awe Strike 4, P1 gains 4, and no damage is dealt so lifelink does nothing.
fn armor_then_awe_strike() -> Board {
    let mut board = Board::new(&[
        (P0, "Baneslayer Angel", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let angel = board.id("Baneslayer Angel");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(angel)));
    board.fight(&["Baneslayer Angel"], &[], |runner| {
        apply_first(runner, P1, |effect| effect.source_name == "Urza's Armor")
    });
    board
}

#[test]
fn armor_then_awe_strike_prevents_the_whole_angel() {
    let board = armor_then_awe_strike();
    let angel = board.id("Baneslayer Angel");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![
                (
                    to_p1.clone(),
                    1,
                    vec![partial(angel, 1, COMBAT)],
                    Some(true)
                ),
                (to_p1, 4, vec![ended(angel, 4, COMBAT)], Some(true)),
            ]
        )]
    );
    assert_eq!([board.runner.life(P0), board.runner.life(P1)], [20, 24]);
}

/// CR 615.7: Mending Hands on Jace Beleren is spent like one on a player.
fn jace_contested() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P1, "Jace Beleren", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    let jace = board.id("Jace Beleren");
    board.p1_casts("Mending Hands", Some(TargetRef::Object(jace)));
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    let mut points = 0;
    board.fight_ids(
        &[
            (giant, AttackTarget::Planeswalker(jace)),
            (bears, AttackTarget::Planeswalker(jace)),
        ],
        &[],
        |runner| {
            points += 1;
            prevent_point_action(
                runner.state(),
                P1,
                None,
                TargetRef::Object(jace),
                &[giant, bears],
                giant,
            )
        },
    );
    assert_eq!(points, 3);
    board
}

#[test]
fn mending_hands_on_jace_is_spent_like_a_shield_on_a_player() {
    let board = jace_contested();
    let [giant, bears, jace] =
        ["Hill Giant", "Grizzly Bears", "Jace Beleren"].map(|name| board.id(name));
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, TargetRef::Object(jace), 1)],
            vec![(
                TargetRef::Object(jace),
                4,
                vec![ended(giant, 3, COMBAT), partial(bears, 1, COMBAT)],
                Some(true)
            )]
        )]
    );
    assert_eq!([board.runner.life(P0), board.runner.life(P1)], [20, 20]);
}

/// A three-player game: Hill Giant attacks P1 under Mending Hands, and Grizzly
/// Bears attacks player 2, whose damage is dealt.
fn three_players() -> Board {
    let mut board = Board::new_n_player(
        3,
        &[
            (P0, "Hill Giant", Zone::Battlefield),
            (P0, "Grizzly Bears", Zone::Battlefield),
            (P1, "Mending Hands", Zone::Hand),
        ],
    );
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    board.fight_ids(
        &[
            (giant, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(PlayerId(2))),
        ],
        &[],
        no_choice,
    );
    board
}

#[test]
fn mending_hands_on_one_defender_leaves_another_players_hit_alone() {
    let board = three_players();
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    let second = TargetRef::Player(PlayerId(2));
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, second, 2)],
            vec![(
                TargetRef::Player(P1),
                3,
                vec![ended(giant, 3, COMBAT)],
                Some(true)
            )]
        )]
    );
    assert_eq!(
        [board.runner.life(P1), board.runner.life(PlayerId(2))],
        [20, 18]
    );
}

/// P0's Walking Ballista, entered with three +1/+1 counters as X = 3, shoots P1
/// twice after P1's Awe Strike.
fn ballista_awe_strike() -> Board {
    let mut board = Board::build(
        GameScenario::new(),
        2,
        &[
            (P0, "Walking Ballista", Zone::Battlefield),
            (P1, "Awe Strike", Zone::Hand),
        ],
        |scenario, cards| {
            let ballista = cards
                .iter()
                .find(|(name, _)| *name == "Walking Ballista")
                .expect("the Ballista")
                .1;
            // A Walking Ballista cast for X = 3 enters with three +1/+1 counters.
            scenario.with_counter(ballista, CounterType::Plus1Plus1, 3);
        },
    );
    let ballista = board.id("Walking Ballista");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(ballista)));
    for _ in 0..2 {
        board.queue_ballista_shot(ballista, TargetRef::Player(P1));
        for _ in 0..2 {
            let response = respond(&mut board.runner, GameAction::PassPriority);
            board.responses.push(response);
        }
    }
    board
}

#[test]
fn awe_strike_ends_only_the_first_of_a_ballistas_activations() {
    let board = ballista_awe_strike();
    let ballista = board.id("Walking Ballista");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![
            (
                vec![],
                vec![(
                    to_p1.clone(),
                    1,
                    vec![ended(ballista, 1, NONCOMBAT)],
                    Some(false)
                )]
            ),
            (vec![(ballista, to_p1, 1)], vec![]),
        ]
    );
    assert_eq!(board.runner.life(P1), 20);
}

/// A blocked Giant takes a stopped shot and then exchanges combat damage with Ballista.
fn ballista_shot_then_combat() -> Board {
    let mut board = Board::build(
        GameScenario::new(),
        2,
        &[
            (P0, "Hill Giant", Zone::Battlefield),
            (P1, "Walking Ballista", Zone::Battlefield),
            (P1, "Awe Strike", Zone::Hand),
            (P1, "Plains", Zone::Battlefield),
        ],
        |scenario, cards| {
            // The permanent has entered with X = 4 before this combat.
            scenario.with_counter(cards[1].1, CounterType::Plus1Plus1, 4);
        },
    );
    let giant = board.id("Hill Giant");
    let ballista = board.id("Walking Ballista");
    board.runner.advance_to_combat();
    respond(
        &mut board.runner,
        GameAction::DeclareAttackers {
            attacks: vec![(giant, AttackTarget::Player(P1))],
            bands: vec![],
        },
    );
    board.runner.pass_both_players();
    respond(
        &mut board.runner,
        GameAction::DeclareBlockers {
            assignments: vec![(ballista, giant)],
        },
    );
    board.p1_casts("Awe Strike", Some(TargetRef::Object(ballista)));
    respond(&mut board.runner, GameAction::PassPriority);
    board.queue_ballista_shot(ballista, TargetRef::Object(giant));
    assert_eq!(board.runner.state().stack.len(), 1);
    board.pass_with_standing_auto_pass();
    board
}

#[test]
fn stopped_ballista_shot_and_combat_are_published_together() {
    let board = ballista_shot_then_combat();
    let giant = board.id("Hill Giant");
    let ballista = board.id("Walking Ballista");
    let responses: Vec<_> = board.hits().collect();
    assert_eq!(responses.len(), 1);
    let events = &responses[0].seen;
    assert_eq!(
        prevented(events),
        vec![(
            TargetRef::Object(giant),
            1,
            vec![ended(ballista, 1, NONCOMBAT)],
            Some(false)
        )]
    );
    let damage_reports: Vec<_> = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::DamagePrevented { .. } | GameEvent::DamageDealt { .. }
            )
        })
        .collect();
    assert!(matches!(
        damage_reports.as_slice(),
        [
            GameEvent::DamagePrevented { .. },
            GameEvent::DamageDealt {
                is_combat: true,
                ..
            },
            GameEvent::DamageDealt {
                is_combat: true,
                ..
            },
        ]
    ));
    let mut hits = dealt(events);
    hits.sort_by_key(|(source, _, _)| *source);
    assert_eq!(
        hits,
        vec![
            (giant, TargetRef::Object(ballista), 3),
            (ballista, TargetRef::Object(giant), 3),
        ]
    );
}

/// Two Ballistas shoot at each other; the shot on top is stopped.
fn ballistas_in_separate_resolutions() -> Board {
    let mut board = Board::build(
        GameScenario::new(),
        2,
        &[
            (P0, "Walking Ballista", Zone::Battlefield),
            (P1, "Walking Ballista", Zone::Battlefield),
            (P1, "Awe Strike", Zone::Hand),
        ],
        |scenario, cards| {
            for &(_, ballista) in &cards[..2] {
                scenario.with_counter(ballista, CounterType::Plus1Plus1, 3);
            }
        },
    );
    let p0_ballista = board.id("Walking Ballista");
    let p1_ballista = board.ids("Walking Ballista").nth(1).unwrap();
    board.p1_casts("Awe Strike", Some(TargetRef::Object(p1_ballista)));
    board.queue_ballista_shot(p0_ballista, TargetRef::Object(p1_ballista));
    respond(&mut board.runner, GameAction::PassPriority);
    board.queue_ballista_shot(p1_ballista, TargetRef::Object(p0_ballista));
    assert_eq!(board.runner.state().stack.len(), 2);
    board.pass_with_standing_auto_pass();
    board
}

#[test]
fn separate_ballista_activations_report_reciprocal_hits_in_one_response() {
    let board = ballistas_in_separate_resolutions();
    let p0_ballista = board.id("Walking Ballista");
    let p1_ballista = board.ids("Walking Ballista").nth(1).unwrap();
    let responses: Vec<_> = board.hits().collect();
    assert_eq!(responses.len(), 1);
    let events = &responses[0].seen;
    assert_eq!(
        prevented(events),
        vec![(
            TargetRef::Object(p0_ballista),
            1,
            vec![ended(p1_ballista, 1, NONCOMBAT)],
            Some(false)
        )]
    );
    assert_eq!(
        dealt(events),
        vec![(p0_ballista, TargetRef::Object(p1_ballista), 1)]
    );
    let types: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented { .. } => Some("prevented"),
            GameEvent::EffectResolved {
                kind: EffectKind::DealDamage,
                source_id,
                ..
            } if *source_id == p1_ballista => Some("ballista 2 resolved"),
            GameEvent::DamageDealt {
                is_combat: false, ..
            } => Some("dealt"),
            _ => None,
        })
        .collect();
    assert_eq!(types, ["prevented", "ballista 2 resolved", "dealt"]);
    let ids: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented {
                damage_batch_id, ..
            }
            | GameEvent::DamageDealt {
                damage_batch_id, ..
            } => *damage_batch_id.get(),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
}

/// Prey Upon under Awe Strike: Hill Giant's damage in the fight is prevented, Grizzly
/// Bears' is not.
fn fight_awe_strike() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Prey Upon", Zone::Hand),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let [giant, bears, prey] =
        ["Hill Giant", "Grizzly Bears", "Prey Upon"].map(|name| board.id(name));
    board.p1_casts("Awe Strike", Some(TargetRef::Object(giant)));
    board
        .runner
        .cast(prey)
        .target_objects(&[giant, bears])
        .commit();
    for _ in 0..2 {
        let response = respond(&mut board.runner, GameAction::PassPriority);
        board.responses.push(response);
    }
    board
}

#[test]
fn awe_strike_ends_one_side_of_a_fight() {
    let board = fight_awe_strike();
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, TargetRef::Object(giant), 2)],
            vec![(
                TargetRef::Object(bears),
                3,
                vec![ended(giant, 3, NONCOMBAT)],
                Some(false)
            )]
        )]
    );
    assert_eq!(board.runner.life(P1), 23);
}

/// Kogla fights as it enters, and P1 answers its trigger with Awe Strike on it.
fn kogla_awe_strike() -> Board {
    let mut board = Board::new(&[
        (P0, "Kogla, the Titan Ape", Zone::Hand),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let [kogla, bears, awe_strike] =
        ["Kogla, the Titan Ape", "Grizzly Bears", "Awe Strike"].map(|name| board.id(name));
    board.runner.cast(kogla).commit();
    let pass =
        |board: &mut Board| [(); 2].map(|_| respond(&mut board.runner, GameAction::PassPriority));
    pass(&mut board);
    respond(
        &mut board.runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        },
    );
    respond(&mut board.runner, GameAction::PassPriority);
    board.runner.cast(awe_strike).target_object(kogla).commit();
    pass(&mut board);
    let fight = pass(&mut board);
    board.responses.extend(fight);
    board
}

#[test]
fn awe_strike_ends_koglas_side_of_the_fight_it_started() {
    let board = kogla_awe_strike();
    let [kogla, bears] = ["Kogla, the Titan Ape", "Grizzly Bears"].map(|name| board.id(name));
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, TargetRef::Object(kogla), 2)],
            vec![(
                TargetRef::Object(bears),
                7,
                vec![ended(kogla, 7, NONCOMBAT)],
                Some(false)
            )]
        )]
    );
    assert_eq!(board.runner.life(P1), 27);
}

/// P1 flashes in Gatta and Luzzu above Kogla, then protects each side of the fight.
fn kogla_gatta_and_awe_strike() -> Board {
    let mut board = Board::new(&[
        (P0, "Kogla, the Titan Ape", Zone::Hand),
        (P1, "Gatta and Luzzu", Zone::Hand),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let [kogla, gatta, awe_strike] =
        ["Kogla, the Titan Ape", "Gatta and Luzzu", "Awe Strike"].map(|name| board.id(name));
    let pass = |board: &mut Board| respond(&mut board.runner, GameAction::PassPriority);
    let pass_window = |board: &mut Board| [(); 2].map(|_| pass(board));
    let choose = |board: &mut Board, object| {
        respond(
            &mut board.runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(object)),
            },
        );
    };

    board.runner.cast(kogla).commit();
    pass(&mut board);
    board.runner.cast(gatta).commit();
    pass_window(&mut board);
    if matches!(
        board.runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
    ) {
        choose(&mut board, gatta);
    }
    pass_window(&mut board); // Gatta and Luzzu's trigger
    pass_window(&mut board); // Kogla enters
    choose(&mut board, gatta);
    pass(&mut board);
    board.runner.cast(awe_strike).target_object(gatta).commit();
    pass_window(&mut board);
    let fight = pass_window(&mut board);
    board.responses.extend(fight);
    board
}

#[test]
fn gatta_rider_resolves_between_two_preventions_from_one_fight() {
    let board = kogla_gatta_and_awe_strike();
    let [kogla, gatta] = ["Kogla, the Titan Ape", "Gatta and Luzzu"].map(|name| board.id(name));
    let responses: Vec<_> = board.hits().collect();
    assert_eq!(responses.len(), 1);
    let events = &responses[0].seen;
    assert!(dealt(events).is_empty());
    assert_eq!(
        prevented(events),
        [
            (
                TargetRef::Object(gatta),
                7,
                vec![ended(kogla, 7, NONCOMBAT)],
                Some(false)
            ),
            (
                TargetRef::Object(kogla),
                1,
                vec![ended(gatta, 1, NONCOMBAT)],
                Some(false)
            ),
        ],
    );
    let report_index = |points| {
        events
            .iter()
            .position(|event| matches!(event, GameEvent::DamagePrevented { amount, .. } if *amount == points))
            .expect("prevention report")
    };
    let first = report_index(7);
    let second = report_index(1);
    assert!(events[first + 1..second].iter().any(|event| matches!(
        event,
        GameEvent::EffectResolved {
            kind: EffectKind::PutCounter,
            ..
        }
    )));
    let batch_id = |index| match &events[index] {
        GameEvent::DamagePrevented {
            damage_batch_id, ..
        } => *damage_batch_id.get(),
        _ => unreachable!("a prevention report index"),
    };
    assert!(batch_id(first).is_some());
    assert_eq!(batch_id(first), batch_id(second));
    let projected = rules_projection(&events[first]).expect("rules projection");
    assert!(projected["data"].get("damage_batch_id").is_none());
}

/// The boards above as P1's client receives them. The client's animation tests read this
/// file.
#[test]
fn prevented_damage_batches_match_the_adapter_fixture() {
    let wire = serde_json::json!({
        "lifelink_choice": lifelink_choice().wire(),
        "contested_shield": contested_shield().wire(),
        "mixed_kinds": mixed_kinds().wire(),
        "two_hits_one_ended": two_hits_one_ended().wire(),
        "redirected_lifelink": redirected_lifelink().wire(),
        "paused_leftover": paused_leftover().wire(),
        "comeuppance_alone": comeuppance_alone().wire(),
        "passage_then_comeuppance": passage_then_comeuppance().wire(),
        "comeuppance_mixed": comeuppance_mixed().wire(),
        "fog_swarm": fog_swarm().wire(),
        "rest_then_fog": rest_then_fog().wire(),
        "fog_then_rest": fog_then_rest().wire(),
        "doubled_rest": doubled_rest().wire(),
        "shock_heal": shock_into("Heal").wire(),
        "shock_mending_hands": shock_into("Mending Hands").wire(),
        "altisaur_defends": altisaur_defends().wire(),
        "altisaur_attacks": altisaur_attacks().wire(),
        "crusader_armors": crusader_armors().wire(),
        "crusader_swarm": crusader_swarm().wire(),
        "fog_trampler_in_swarm": fog_trampler_in_swarm().wire(),
        "knight_then_wurm": knight_then_wurm().wire(),
        "elves_armor": elves_armor().wire(),
        "bears_armors": bears_armors().wire(),
        "awe_strike_exchange": awe_strike_exchange().wire(),
        "awe_strike_blocker": awe_strike_blocker().wire(),
        "awe_strike_two_blockers": awe_strike_two_blockers().wire(),
        "awe_strike_first_striker": awe_strike_first_striker().wire(),
        "awe_strike_crusader": awe_strike_crusader().wire(),
        "fog_two_attackers": fog_two_attackers().wire(),
        "fog_two_targets": fog_two_targets().wire(),
        "elves_mending_hands": elves_mending_hands().wire(),
        "armor_then_awe_strike": armor_then_awe_strike().wire(),
        "jace_contested": jace_contested().wire(),
        "three_players": three_players().wire(),
        "ballista_awe_strike": ballista_awe_strike().wire(),
        "ballista_shot_then_combat": ballista_shot_then_combat().wire(),
        "ballistas_in_separate_resolutions": ballistas_in_separate_resolutions().wire(),
        "fight_awe_strike": fight_awe_strike().wire(),
        "kogla_awe_strike": kogla_awe_strike().wire(),
        "kogla_gatta_and_awe_strike": kogla_gatta_and_awe_strike().wire(),
    });

    const PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/adapter-contract/prevented_damage_batches.json"
    );
    const UPDATE_VAR: &str = "PHASE_UPDATE_PREVENTED_DAMAGE_FIXTURE";
    if std::env::var_os(UPDATE_VAR).as_deref() == Some(std::ffi::OsStr::new("1")) {
        let mut text = serde_json::to_string_pretty(&wire).unwrap();
        text.push('\n');
        std::fs::write(PATH, text).expect("write prevented-damage adapter fixture");
    } else {
        let text = std::fs::read_to_string(PATH).expect("read prevented-damage adapter fixture");
        let expected: serde_json::Value =
            serde_json::from_str(&text).expect("parse adapter fixture");
        pretty_assertions::assert_eq!(wire, expected, "regenerate with {UPDATE_VAR}=1");
    }
}
