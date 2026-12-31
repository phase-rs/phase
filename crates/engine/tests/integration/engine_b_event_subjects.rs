//! Engine B reads which object each zone-change event is about, and whether a node's object can
//! reach a zone its ability functions from (#12214). Every board plants real cards for P0 and
//! reads the sources `refresh_carrying` builds: one per `object_sources` key over P0's objects
//! outside the library.

use engine::analysis::ability_graph::{
    ability_graph_from_sources, candidate_cycles_from_sources, filler_candidates, filler_role,
    object_sources, AbilityGraph, AbilitySlot, AbilitySource, AxisKey, CandidateCycle, NodeOrigin,
};
use engine::analysis::resource::ResourceAxis;
use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::create_object_from_card_face;
use engine::game::game_object::GameObject;
use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::{TargetFilter, TypeFilter};
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration fixture")
}

/// How a card is planted.
#[derive(Clone, Copy)]
enum Plant {
    Card,
    /// A token with the card's characteristics (CR 111.1).
    Token,
    /// The card transformed, back face up.
    Transformed,
}

fn plant(state: &mut GameState, name: &str, zone: Zone, how: Plant) -> ObjectId {
    let face = db()
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("fixture lacks {name}"));
    let id = create_object_from_card_face(state, face, P0);
    engine::game::zones::move_to_zone(state, id, zone, &mut Vec::new());
    match how {
        Plant::Card => {}
        Plant::Token => state.objects.get_mut(&id).expect("planted").is_token = true,
        Plant::Transformed => {
            engine::game::printed_cards::populate_back_face_if_dfc(
                state.objects.get_mut(&id).expect("planted"),
                db(),
                face,
            );
            engine::game::transform::transform_permanent(state, id, &mut Vec::new())
                .expect("a transforming double-faced card");
        }
    }
    id
}

fn board(cards: &[(&str, Zone)]) -> GameState {
    board_planted(
        &cards
            .iter()
            .map(|(name, zone)| (*name, *zone, Plant::Card))
            .collect::<Vec<_>>(),
    )
}

fn board_planted(cards: &[(&str, Zone, Plant)]) -> GameState {
    let mut state = GameScenario::new().build().state().clone();
    for (name, zone, how) in cards {
        plant(&mut state, name, *zone, *how);
    }
    state.layers_dirty = engine::types::game_state::LayersDirty::full();
    engine::game::layers::evaluate_layers(&mut state);
    state
}

/// A node selector: the object's label (`name@Zone`, `[token]` for a token) and its slot.
#[derive(Clone, Copy)]
enum Slot {
    Is(AbilitySlot),
    AnyGranted,
    AnyTrigger,
    AnyAbility,
}

impl Slot {
    fn admits(self, slot: AbilitySlot) -> bool {
        match self {
            Slot::Is(want) => slot == want,
            Slot::AnyGranted => matches!(slot, AbilitySlot::Granted { .. }),
            Slot::AnyTrigger => matches!(slot, AbilitySlot::Trigger(_)),
            Slot::AnyAbility => matches!(slot, AbilitySlot::Ability(_)),
        }
    }
}

const fn ability(i: usize) -> Slot {
    Slot::Is(AbilitySlot::Ability(i))
}

const fn trigger(i: usize) -> Slot {
    Slot::Is(AbilitySlot::Trigger(i))
}

const fn replacement(i: usize) -> Slot {
    Slot::Is(AbilitySlot::Replacement(i))
}

struct Read {
    labels: Vec<String>,
    graph: AbilityGraph,
    cycles: Vec<CandidateCycle>,
}

fn label(object: &GameObject) -> String {
    format!(
        "{}@{:?}{}",
        object.name,
        object.zone,
        if object.is_token { "[token]" } else { "" }
    )
}

fn read(state: &GameState) -> Read {
    let (labels, sources): (Vec<String>, Vec<AbilitySource<'_>>) = object_sources(
        state
            .objects
            .values()
            .filter(|o| (o.owner == P0 || o.controller == P0) && o.zone != Zone::Library),
    )
    .into_iter()
    .map(|(object, source, _)| (label(object), source))
    .unzip();
    Read {
        labels,
        graph: ability_graph_from_sources(&sources),
        cycles: candidate_cycles_from_sources(&sources),
    }
}

impl Read {
    fn is(&self, origin: NodeOrigin, who: &str, slot: Slot) -> bool {
        self.labels[origin.source] == who && slot.admits(origin.slot)
    }

    fn admitted(&self, who: &str, slot: Slot) -> bool {
        self.graph
            .node_weights()
            .any(|node| self.is(node.origin, who, slot))
    }

    /// An edge from `from` to `to`, through `axis` when one is named.
    fn edge(&self, from: (&str, Slot), to: (&str, Slot), axis: Option<AxisKey>) -> bool {
        self.graph.edge_indices().any(|e| {
            let (a, b) = self.graph.edge_endpoints(e).expect("an edge has endpoints");
            self.is(self.graph[a].origin, from.0, from.1)
                && self.is(self.graph[b].origin, to.0, to.1)
                && axis.is_none_or(|axis| self.graph[e].via.contains(&axis))
        })
    }

    fn cycle_with(&self, members: &[(&str, Slot)]) -> bool {
        self.cycles
            .iter()
            .any(|cycle| self.holds_all(cycle, members))
    }

    fn holds_all(&self, cycle: &CandidateCycle, members: &[(&str, Slot)]) -> bool {
        members.iter().all(|(who, slot)| {
            cycle
                .members
                .iter()
                .any(|origin| self.is(*origin, who, *slot))
        })
    }

    /// Whether any cycle holds a node of an object whose label starts with one of `prefixes`.
    fn any_cycle_holds(&self, prefixes: &[&str]) -> bool {
        self.cycles.iter().any(|cycle| {
            cycle.members.iter().any(|origin| {
                prefixes
                    .iter()
                    .any(|prefix| self.labels[origin.source].starts_with(prefix))
            })
        })
    }
}

/// The #12214 board.
const F1: [(&str, Zone); 7] = [
    ("Cauldron Familiar", Zone::Battlefield),
    ("Carrion Feeder", Zone::Battlefield),
    ("Samwise Gamgee", Zone::Battlefield),
    ("Samwise Gamgee", Zone::Graveyard),
    ("Marsh Flats", Zone::Graveyard),
    ("Windswept Heath", Zone::Graveyard),
    ("Young Wolf", Zone::Hand),
];

const EXCLUDED: [&str; 4] = [
    "Marsh Flats",
    "Windswept Heath",
    "Samwise Gamgee@Graveyard",
    "Young Wolf",
];

fn feeder_loop(r: &Read, familiar: &str) -> bool {
    r.cycle_with(&[
        ("Carrion Feeder@Battlefield", ability(0)),
        (familiar, ability(0)),
        ("Samwise Gamgee@Battlefield", trigger(0)),
    ])
}

fn f1_with(zone: Zone) -> Vec<(&'static str, Zone)> {
    let mut cards = F1.to_vec();
    cards[0].1 = zone;
    cards
}

#[test]
fn f1_the_feeder_loop_cycles_without_graveyard_or_hand_objects() {
    let f1 = read(&board(&F1));
    assert!(feeder_loop(&f1, "Cauldron Familiar@Battlefield"));
    assert!(!f1.any_cycle_holds(&EXCLUDED));
}

#[test]
fn f2_without_the_feeder_no_cycle_holds_the_familiars_return() {
    let cards: Vec<_> = F1
        .iter()
        .copied()
        .filter(|(name, _)| *name != "Carrion Feeder")
        .collect();
    let f2 = read(&board(&cards));
    assert!(!f2
        .cycles
        .iter()
        .any(|cycle| cycle.members.iter().any(|origin| {
            f2.labels[origin.source].starts_with("Cauldron Familiar")
                && origin.slot == AbilitySlot::Ability(0)
        })));
}

#[test]
fn f3_an_exiled_familiar_makes_no_cycle() {
    let f3 = read(&board(&f1_with(Zone::Exile)));
    assert!(f3.cycles.is_empty());
}

#[test]
fn f4_a_graveyard_familiar_is_in_the_feeder_loop() {
    let f4 = read(&board(&f1_with(Zone::Graveyard)));
    assert!(feeder_loop(&f4, "Cauldron Familiar@Graveyard"));
}

fn f1_plus(extra: (&'static str, Zone)) -> Read {
    let mut cards = F1.to_vec();
    cards.push(extra);
    read(&board(&cards))
}

#[test]
fn gf_ghostly_flicker_in_hand_brings_no_graveyard_or_hand_card() {
    let r = f1_plus(("Ghostly Flicker", Zone::Hand));
    assert!(feeder_loop(&r, "Cauldron Familiar@Battlefield"));
    assert!(!r.any_cycle_holds(&EXCLUDED));
}

#[test]
fn cc_conjurers_closet_brings_no_graveyard_or_hand_card() {
    let r = f1_plus(("Conjurer's Closet", Zone::Battlefield));
    assert!(feeder_loop(&r, "Cauldron Familiar@Battlefield"));
    assert!(!r.any_cycle_holds(&EXCLUDED));
}

#[test]
fn fw_flickerwisp_brings_no_graveyard_or_hand_card() {
    let r = f1_plus(("Flickerwisp", Zone::Battlefield));
    assert!(feeder_loop(&r, "Cauldron Familiar@Battlefield"));
    assert!(!r.any_cycle_holds(&EXCLUDED));
}

#[test]
fn kj_kiki_jiki_brings_no_graveyard_or_hand_card_and_feeds_no_nontoken_trigger() {
    let r = f1_plus(("Kiki-Jiki, Mirror Breaker", Zone::Battlefield));
    assert!(feeder_loop(&r, "Cauldron Familiar@Battlefield"));
    assert!(!r.any_cycle_holds(&EXCLUDED));
    assert!(!r.edge(
        ("Kiki-Jiki, Mirror Breaker@Battlefield", ability(0)),
        ("Samwise Gamgee@Battlefield", trigger(0)),
        None,
    ));
}

fn kiki_pestermite_samwise() -> Read {
    read(&board(&[
        ("Kiki-Jiki, Mirror Breaker", Zone::Battlefield),
        ("Pestermite", Zone::Battlefield),
        ("Samwise Gamgee", Zone::Battlefield),
    ]))
}

#[test]
fn ks_a_token_copy_does_not_feed_another_nontoken_creature() {
    let ks = kiki_pestermite_samwise();
    assert!(!ks.edge(
        ("Kiki-Jiki, Mirror Breaker@Battlefield", ability(0)),
        ("Samwise Gamgee@Battlefield", trigger(0)),
        None,
    ));
}

#[test]
fn ks_reach_a_token_copy_fires_the_copied_creatures_enters_trigger() {
    let ks = kiki_pestermite_samwise();
    assert!(ks.edge(
        ("Kiki-Jiki, Mirror Breaker@Battlefield", ability(0)),
        ("Pestermite@Battlefield", trigger(0)),
        Some(AxisKey::Etb),
    ));
    assert!(ks.cycle_with(&[
        ("Kiki-Jiki, Mirror Breaker@Battlefield", ability(0)),
        ("Pestermite@Battlefield", trigger(0)),
    ]));
}

#[test]
fn rh0_nothing_brings_archaeomancer_back() {
    let rh0 = read(&board(&[
        ("Viscera Seer", Zone::Battlefield),
        ("Archaeomancer", Zone::Battlefield),
    ]));
    assert!(!rh0.admitted("Archaeomancer@Battlefield", trigger(0)));
}

#[test]
fn rh_a_granted_self_return_does_not_bring_archaeomancer() {
    let rh = read(&board(&[
        ("Viscera Seer", Zone::Battlefield),
        ("Archaeomancer", Zone::Battlefield),
        ("Reborn Hero", Zone::Battlefield),
    ]));
    assert!(!rh.admitted("Archaeomancer@Battlefield", trigger(0)));
    assert!(rh.cycle_with(&[
        ("Viscera Seer@Battlefield", ability(0)),
        ("Reborn Hero@Battlefield", Slot::AnyGranted),
    ]));
}

#[test]
fn as_an_embalm_token_brings_only_the_angel() {
    let as_ = read(&board(&[
        ("Angel of Sanctions", Zone::Graveyard),
        ("Archaeomancer", Zone::Battlefield),
    ]));
    assert!(!as_.admitted("Archaeomancer@Battlefield", trigger(0)));
    assert!(as_.admitted("Angel of Sanctions@Graveyard", trigger(0)));
}

fn extra_turn_cycle_holds(r: &Read, members: &[(&str, Slot)]) -> bool {
    r.cycles.iter().any(|cycle| {
        cycle.unbounded.contains(&ResourceAxis::ExtraTurns) && r.holds_all(cycle, members)
    })
}

#[test]
fn c0_flickered_returners_are_in_the_extra_turn_cycle() {
    let mut cards = vec![
        ("Archaeomancer", Zone::Battlefield),
        ("Mnemonic Wall", Zone::Battlefield),
        ("Time Warp", Zone::Hand),
        ("Ghostly Flicker", Zone::Hand),
    ];
    cards.extend([("Island", Zone::Battlefield); 8]);
    let c0 = read(&board(&cards));
    assert!(extra_turn_cycle_holds(
        &c0,
        &[
            ("Archaeomancer@Battlefield", trigger(0)),
            ("Mnemonic Wall@Battlefield", trigger(0)),
        ],
    ));
}

fn deadeye_archaeomancer(warp: Zone) -> Read {
    let mut cards = vec![
        ("Deadeye Navigator", Zone::Battlefield),
        ("Archaeomancer", Zone::Battlefield),
        ("Time Warp", warp),
    ];
    cards.extend([("Island", Zone::Battlefield); 8]);
    read(&board(&cards))
}

const DEADEYE_LOOP: [(&str, Slot); 2] = [
    ("Archaeomancer@Battlefield", trigger(0)),
    ("Deadeye Navigator@Battlefield", Slot::AnyGranted),
];

#[test]
fn d1_deadeyes_granted_flicker_names_the_paired_creature() {
    assert!(extra_turn_cycle_holds(
        &deadeye_archaeomancer(Zone::Hand),
        &DEADEYE_LOOP
    ));
}

#[test]
fn d1g_deadeyes_granted_flicker_with_time_warp_in_the_graveyard() {
    assert!(extra_turn_cycle_holds(
        &deadeye_archaeomancer(Zone::Graveyard),
        &DEADEYE_LOOP
    ));
}

#[test]
fn w_flickerwisp_brings_archaeomancer() {
    let w = read(&board(&[
        ("Flickerwisp", Zone::Battlefield),
        ("Archaeomancer", Zone::Battlefield),
    ]));
    assert!(w.admitted("Archaeomancer@Battlefield", trigger(0)));
}

#[test]
fn k_reveillark_brings_karmic_guide_into_one_cycle() {
    let k = read(&board(&[
        ("Karmic Guide", Zone::Battlefield),
        ("Reveillark", Zone::Battlefield),
        ("Viscera Seer", Zone::Battlefield),
    ]));
    assert!(k.admitted("Karmic Guide@Battlefield", trigger(0)));
    assert!(k.cycle_with(&[
        ("Viscera Seer@Battlefield", ability(0)),
        ("Reveillark@Battlefield", trigger(0)),
        ("Karmic Guide@Battlefield", trigger(0)),
    ]));
}

#[test]
fn bl_a_self_enters_replacement_in_hand_is_admitted_when_returned() {
    let bl = read(&board(&[
        ("Walking Ballista", Zone::Hand),
        ("Karmic Guide", Zone::Battlefield),
        ("Viscera Seer", Zone::Battlefield),
    ]));
    assert!(bl.admitted("Walking Ballista@Hand", replacement(0)));
}

#[test]
fn bl0_a_self_enters_replacement_in_hand_needs_a_bringer() {
    let bl0 = read(&board(&[("Walking Ballista", Zone::Hand)]));
    assert!(!bl0.admitted("Walking Ballista@Hand", replacement(0)));
}

#[test]
fn blb_a_self_enters_replacement_on_the_battlefield_needs_a_bringer() {
    let blb = read(&board(&[("Walking Ballista", Zone::Battlefield)]));
    assert!(!blb.admitted("Walking Ballista@Battlefield", replacement(0)));
}

#[test]
fn je_a_returned_creature_is_the_one_that_died() {
    let je = read(&board(&[
        ("Journey to Eternity", Zone::Battlefield),
        ("Samwise Gamgee", Zone::Graveyard),
        ("Young Wolf", Zone::Hand),
    ]));
    assert!(!je.admitted("Young Wolf@Hand", trigger(0)));
    assert!(je.admitted("Samwise Gamgee@Graveyard", trigger(0)));
}

#[test]
fn bg_a_searched_aura_is_chosen_in_the_library_and_hand() {
    let bg = read(&board(&[
        ("Boonweaver Giant", Zone::Battlefield),
        ("Young Wolf", Zone::Hand),
        ("Rancor", Zone::Hand),
    ]));
    assert!(!bg.admitted("Young Wolf@Hand", trigger(0)));
    assert!(bg.admitted("Rancor@Hand", trigger(0)));
}

fn prairie_acts(zone: Zone) -> bool {
    let ag = read(&board(&[
        ("Agyrem", Zone::Battlefield),
        ("Restless Prairie", zone),
    ]));
    let prairie = format!("Restless Prairie@{zone:?}");
    ag.graph.node_weights().any(|node| {
        ag.labels[node.origin.source] == prairie
            && !matches!(node.origin.slot, AbilitySlot::Replacement(_))
    })
}

#[test]
fn ag_agyrem_returns_a_graveyard_land_that_died() {
    assert!(prairie_acts(Zone::Graveyard));
}

#[test]
fn agh_agyrem_does_not_bring_a_land_in_hand() {
    assert!(!prairie_acts(Zone::Hand));
}

fn crowbar_karmic_guide() -> Read {
    read(&board(&[
        ("Citizen's Crowbar", Zone::Battlefield),
        ("Karmic Guide", Zone::Battlefield),
    ]))
}

/// CR 201.5a: "Sacrifice Citizen's Crowbar" moves the Crowbar, so only the Crowbar's return
/// brings the granted ability back; the Familiar returning itself does not.
#[test]
fn cb_a_granted_sacrifice_of_the_granter_needs_the_granter_back() {
    let cb = read(&board(&[
        ("Citizen's Crowbar", Zone::Battlefield),
        ("Cauldron Familiar", Zone::Graveyard),
    ]));
    assert!(cb.admitted("Citizen's Crowbar@Battlefield", Slot::AnyGranted));
    assert!(!cb.edge(
        ("Cauldron Familiar@Graveyard", ability(0)),
        ("Citizen's Crowbar@Battlefield", Slot::AnyGranted),
        Some(AxisKey::Etb),
    ));
}

#[test]
fn cb_reach_the_granted_sacrifice_needs_its_granter_to_enter() {
    let cb = crowbar_karmic_guide();
    assert!(cb.graph.node_weights().any(|node| {
        cb.is(
            node.origin,
            "Citizen's Crowbar@Battlefield",
            Slot::AnyGranted,
        ) && node.requires.contains(&AxisKey::Etb)
    }));
}

#[test]
fn dr_a_graveyard_trigger_in_hand_is_admitted() {
    let dr = read(&board(&[("Dread", Zone::Hand)]));
    assert!(dr.admitted("Dread@Hand", trigger(1)));
}

#[test]
fn f5_a_graveyard_ability_in_hand_is_admitted() {
    let f5 = read(&board(&f1_with(Zone::Hand)));
    assert!(f5.admitted("Cauldron Familiar@Hand", ability(0)));
}

#[test]
fn ff_a_transformed_saga_returning_feeds_samwise() {
    let ff = read(&board_planted(&[
        ("Elesh Norn", Zone::Battlefield, Plant::Transformed),
        ("Samwise Gamgee", Zone::Battlefield, Plant::Card),
    ]));
    let saga = ff
        .labels
        .iter()
        .find(|label| !label.starts_with("Samwise"))
        .expect("the saga")
        .clone();
    assert!(ff.edge(
        (&saga, Slot::AnyTrigger),
        ("Samwise Gamgee@Battlefield", trigger(0)),
        Some(AxisKey::Etb),
    ));
}

#[test]
fn yg_a_returning_creature_is_food_fodder_under_ygra() {
    let yg = read(&board(&[
        ("Ygra, Eater of All", Zone::Battlefield),
        ("Samwise Gamgee", Zone::Battlefield),
        ("Cauldron Familiar", Zone::Graveyard),
    ]));
    assert!(yg.edge(
        ("Cauldron Familiar@Graveyard", ability(0)),
        ("Samwise Gamgee@Battlefield", Slot::AnyAbility),
        Some(AxisKey::Etb),
    ));
}

#[test]
fn cj_a_conjured_card_is_a_nontoken_creature() {
    let cj = read(&board(&[
        ("A Golden Opportunity", Zone::Battlefield),
        ("Samwise Gamgee", Zone::Battlefield),
    ]));
    assert!(cj.edge(
        ("A Golden Opportunity@Battlefield", Slot::AnyTrigger),
        ("Samwise Gamgee@Battlefield", trigger(0)),
        Some(AxisKey::Etb),
    ));
}

fn young_wolf_twins(token_first: bool) -> Read {
    let card = ("Young Wolf", Zone::Battlefield, Plant::Card);
    let token = ("Young Wolf", Zone::Battlefield, Plant::Token);
    let (first, second) = if token_first {
        (token, card)
    } else {
        (card, token)
    };
    read(&board_planted(&[
        first,
        second,
        ("Samwise Gamgee", Zone::Battlefield, Plant::Card),
    ]))
}

fn card_undying_feeds_samwise(yt: &Read) -> bool {
    yt.edge(
        ("Young Wolf@Battlefield", trigger(0)),
        ("Samwise Gamgee@Battlefield", trigger(0)),
        Some(AxisKey::Etb),
    )
}

#[test]
fn yt_card_first_the_card_twin_feeds_samwise() {
    assert!(card_undying_feeds_samwise(&young_wolf_twins(false)));
}

#[test]
fn yt_token_first_the_card_twin_feeds_samwise() {
    assert!(card_undying_feeds_samwise(&young_wolf_twins(true)));
}

fn station_spellbomb(zone: Zone) -> (Read, String) {
    let sm = read(&board(&[
        ("Salvaging Station", Zone::Battlefield),
        ("March of the Machines", Zone::Battlefield),
        ("Pyrite Spellbomb", zone),
    ]));
    (sm, format!("Pyrite Spellbomb@{zone:?}"))
}

fn station_loop(sm: &Read, bomb: &str) {
    assert!(sm.edge(
        ("Salvaging Station@Battlefield", ability(0)),
        (bomb, ability(1)),
        Some(AxisKey::Etb),
    ));
    assert!(sm.cycle_with(&[
        (bomb, ability(1)),
        ("Salvaging Station@Battlefield", ability(0)),
        ("Salvaging Station@Battlefield", trigger(0)),
    ]));
}

/// A face is read only where the choice is made in the zone its object is in now: March of the
/// Machines makes the Spellbomb a creature on the battlefield, not in the graveyard Salvaging
/// Station returns it from.
#[test]
fn smb_a_choice_after_a_move_reads_the_face_as_unknown() {
    let (sm, bomb) = station_spellbomb(Zone::Battlefield);
    station_loop(&sm, &bomb);
}

#[test]
fn smg_a_choice_in_the_objects_zone_reads_its_face() {
    let (sm, bomb) = station_spellbomb(Zone::Graveyard);
    station_loop(&sm, &bomb);
}

/// The grantee side of the same rule: Mycosynth Lattice makes the returned Familiar an artifact
/// on the battlefield, where Food Fight's granted self-sacrifice reads it, though in the
/// graveyard it is a creature card and no artifact.
#[test]
fn gs_a_grantee_filter_after_the_grantees_own_move_reads_the_face_as_unknown() {
    let gs = read(&board(&[
        ("Mycosynth Lattice", Zone::Battlefield),
        ("Food Fight", Zone::Battlefield),
        ("Cauldron Familiar", Zone::Graveyard),
    ]));
    assert!(gs.edge(
        ("Cauldron Familiar@Graveyard", ability(0)),
        ("Food Fight@Battlefield", Slot::AnyGranted),
        Some(AxisKey::Etb),
    ));
}

/// CR 707.9b: an embalm token copies the card except as the embalm says, so it is a Zombie
/// whatever the card is now: Angel of Sanctions' embalm feeds Champion of the Perished.
#[test]
fn ac_an_embalm_token_feeds_champion_of_the_perished() {
    let ac = read(&board(&[
        ("Angel of Sanctions", Zone::Graveyard),
        ("Champion of the Perished", Zone::Battlefield),
    ]));
    assert!(ac.edge(
        ("Angel of Sanctions@Graveyard", Slot::AnyAbility),
        ("Champion of the Perished@Battlefield", trigger(0)),
        Some(AxisKey::Etb),
    ));
}

fn layered(mut state: GameState) -> GameState {
    state.layers_dirty = engine::types::game_state::LayersDirty::full();
    engine::game::layers::evaluate_layers(&mut state);
    state
}

/// Two Carrion Feeders, the one first met holding Effluence Devourer's perpetual grant when
/// `granted_first`.
fn granted_feeders(granted_first: bool) -> Read {
    let mut state = GameScenario::new().build().state().clone();
    let a = plant(&mut state, "Carrion Feeder", Zone::Battlefield, Plant::Card);
    let b = plant(&mut state, "Carrion Feeder", Zone::Battlefield, Plant::Card);
    let devourer = db()
        .get_face_by_name("Effluence Devourer")
        .expect("fixture has Effluence Devourer");
    let engine::types::ability::Effect::ApplyPerpetual { modification, .. } = &*devourer.triggers
        [0]
    .execute
    .as_ref()
    .expect("an executed trigger")
    .effect
    else {
        panic!("Effluence Devourer's trigger grants perpetually");
    };
    let granted = if granted_first == (a < b) { a } else { b };
    state
        .objects
        .get_mut(&granted)
        .expect("planted")
        .apply_perpetual_modification(modification, &[]);
    read(&layered(state))
}

#[test]
fn pg_granted_first_the_perpetual_grant_has_a_node() {
    assert!(granted_feeders(true).admitted("Carrion Feeder@Battlefield", ability(1)));
}

#[test]
fn pg_plain_first_the_perpetual_grant_has_a_node() {
    assert!(granted_feeders(false).admitted("Carrion Feeder@Battlefield", ability(1)));
}

fn room_db() -> &'static CardDatabase {
    static DB: std::sync::OnceLock<CardDatabase> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        CardDatabase::from_export(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/issue_7591_cards.json"),
        )
        .expect("Room fixture")
    })
}

/// Greenhouse // Rickety Gazebo Rooms on the battlefield, in planting order, each with its left
/// door (Greenhouse) unlocked as given.
fn greenhouses(unlocked: &[bool]) -> Read {
    use engine::game::scenario_db::GameScenarioDbExt;
    let mut scenario = GameScenario::new();
    let ids: Vec<ObjectId> = unlocked
        .iter()
        .map(|_| scenario.add_real_card(P0, "Greenhouse", Zone::Hand, room_db()))
        .collect();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), room_db());
    let mut state = runner.state().clone();
    for (id, left_unlocked) in ids.iter().zip(unlocked) {
        engine::game::zones::move_to_zone(&mut state, *id, Zone::Battlefield, &mut Vec::new());
        state.objects.get_mut(id).expect("planted").room_unlocks =
            Some(engine::game::game_object::RoomUnlockState {
                left_unlocked: *left_unlocked,
                right_unlocked: false,
            });
    }
    read(&layered(state))
}

fn greenhouse_grant(r: &Read) -> bool {
    r.admitted("Greenhouse@Battlefield", Slot::AnyGranted)
}

/// CR 709.5 + CR 709.5c: Greenhouse's "Lands you control have "{T}: Add one mana of any color."" functions
/// only while its door is unlocked.
#[test]
fn rm_an_unlocked_greenhouse_grants_and_a_locked_one_does_not() {
    assert!(greenhouse_grant(&greenhouses(&[true])));
    assert!(!greenhouse_grant(&greenhouses(&[false])));
}

#[test]
fn rm_unlocked_first_the_unlocked_twin_grants() {
    assert!(greenhouse_grant(&greenhouses(&[true, false])));
}

#[test]
fn rm_locked_first_the_unlocked_twin_grants() {
    assert!(greenhouse_grant(&greenhouses(&[false, true])));
}

fn planted(cards: &[(&str, Zone)]) -> (GameState, Vec<ObjectId>) {
    let mut state = GameScenario::new().build().state().clone();
    let ids = cards
        .iter()
        .map(|(name, zone)| plant(&mut state, name, *zone, Plant::Card))
        .collect();
    (layered(state), ids)
}

fn exiled(mut state: GameState, id: ObjectId) -> GameState {
    engine::game::zones::move_to_zone(&mut state, id, Zone::Exile, &mut Vec::new());
    layered(state)
}

/// The #12214 board with a second Carrion Feeder: in the window both sacrifices have a role and
/// are candidates; with Feeder A exiled, Feeder B's sacrifice fills A's role.
#[test]
fn fq1_a_twin_feeders_sacrifice_fills_the_exiled_ones_role() {
    let mut cards = F1.to_vec();
    cards.push(("Carrion Feeder", Zone::Battlefield));
    let (state, ids) = planted(&cards);
    let (feeder_a, feeder_b) = (ids[1], ids[7]);
    let role = filler_role(&state, P0, (feeder_a, 0));
    assert!(!role.is_empty());
    assert!(!filler_role(&state, P0, (feeder_b, 0)).is_empty());
    let window = filler_candidates(&state, P0, &role);
    assert!(window.contains(&(feeder_a, 0)) && window.contains(&(feeder_b, 0)));
    let stop = filler_candidates(&exiled(state, feeder_a), P0, &role);
    assert!(stop.contains(&(feeder_b, 0)));
}

/// Relic of Progenitus' "{T}: Target player exiles a card from their graveyard." is in no cycle:
/// it has no role, and an empty role has no fillers.
#[test]
fn fq0_a_play_in_no_cycle_has_no_role_and_no_fillers() {
    let mut cards = vec![("Relic of Progenitus", Zone::Battlefield)];
    cards.extend(F1);
    let (state, ids) = planted(&cards);
    assert!(!filler_role(&state, P0, (ids[2], 0)).is_empty());
    let role = filler_role(&state, P0, (ids[0], 0));
    assert!(role.is_empty());
    assert!(filler_candidates(&state, P0, &role).is_empty());
}

/// Splinter Twin's granted "{T}: Create a token that's a copy of this creature, ..." is
/// Pestermite's own activated ability: with Kiki-Jiki exiled, it fills Kiki-Jiki's role.
#[test]
fn fq2_a_granted_copy_ability_fills_kiki_jikis_role() {
    let (mut state, ids) = planted(&[
        ("Kiki-Jiki, Mirror Breaker", Zone::Battlefield),
        ("Pestermite", Zone::Battlefield),
        ("Splinter Twin", Zone::Battlefield),
    ]);
    let (kiki, pestermite, twin) = (ids[0], ids[1], ids[2]);
    engine::game::effects::attach::attach_to(&mut state, twin, pestermite);
    assert!(state.objects[&pestermite].attachments.contains(&twin));
    let state = layered(state);
    let role = filler_role(&state, P0, (kiki, 0));
    assert!(!role.is_empty());
    let stop = filler_candidates(&exiled(state, kiki), P0, &role);
    assert!(stop.iter().any(|(object, _)| *object == pestermite));
}

/// CR 603.6c + CR 109.2: Flickerwisp's "exile another target permanent" names no zone, and a
/// permanent is on the battlefield, so the exile is a leaves-the-battlefield event: it feeds Fiend
/// Hunter's "When this creature leaves the battlefield, return the exiled card to the battlefield
/// under its owner's control." Ashiok, Nightmare Weaver's "[−10]: Exile all cards from all
/// opponents' hands and graveyards." moves no permanent, and feeds nothing.
#[test]
fn fwl_an_exile_of_a_permanent_leaves_the_battlefield() {
    let fwl = read(&board(&[
        ("Flickerwisp", Zone::Battlefield),
        ("Fiend Hunter", Zone::Battlefield),
        ("Ashiok, Nightmare Weaver", Zone::Battlefield),
    ]));
    assert!(fwl.edge(
        ("Flickerwisp@Battlefield", trigger(0)),
        ("Fiend Hunter@Battlefield", trigger(1)),
        Some(AxisKey::Ltb),
    ));
    assert!(fwl.admitted("Ashiok, Nightmare Weaver@Battlefield", ability(2)));
    assert!(!fwl.edge(
        ("Ashiok, Nightmare Weaver@Battlefield", ability(2)),
        ("Fiend Hunter@Battlefield", trigger(1)),
        None,
    ));
}

/// Every zone-change trigger reads its halves as the runtime matcher does. Each row's board is
/// `cards` on P0's battlefield.
fn on_battlefield(cards: &[&str]) -> Read {
    read(&board(
        &cards
            .iter()
            .map(|name| (*name, Zone::Battlefield))
            .collect::<Vec<_>>(),
    ))
}

const FLICKERWISP: (&str, Slot) = ("Flickerwisp@Battlefield", trigger(0));
const ALTAR: (&str, Slot) = ("Ashnod's Altar@Battlefield", ability(0));

/// CR 109.2 + CR 113.6: Syr Vondam, Sunstar Exemplar's "Whenever another creature you control
/// dies or is put into exile" and "When Syr Vondam dies or is put into exile while its power is 4
/// or greater" name no origin; their exile halves watch a creature leave the battlefield, which
/// Flickerwisp's "exile another target permanent" does.
#[test]
fn sv_an_originless_exile_trigger_watches_the_battlefield() {
    let sv = on_battlefield(&["Syr Vondam, Sunstar Exemplar", "Flickerwisp"]);
    assert!(sv.admitted("Syr Vondam, Sunstar Exemplar@Battlefield", trigger(0)));
    for slot in [trigger(1), trigger(3)] {
        assert!(sv.edge(
            FLICKERWISP,
            ("Syr Vondam, Sunstar Exemplar@Battlefield", slot),
            Some(AxisKey::Ltb),
        ));
    }
}

/// CR 603.6c: The War Doctor's "whenever one or more other cards are put into exile from
/// anywhere" triggers on a move from the battlefield too.
#[test]
fn wd_an_exile_from_anywhere_watches_the_battlefield() {
    let wd = on_battlefield(&["The War Doctor", "Flickerwisp"]);
    assert!(wd.edge(
        FLICKERWISP,
        ("The War Doctor@Battlefield", trigger(1)),
        Some(AxisKey::Ltb),
    ));
}

/// CR 109.2: Kaya, Spirits' Justice's "one or more creatures you control and/or creature cards in
/// your graveyard are put into exile" chooses per branch: its creatures are on the battlefield.
#[test]
fn ky_an_or_description_chooses_in_each_branchs_zones() {
    let ky = on_battlefield(&["Kaya, Spirits' Justice", "Flickerwisp"]);
    assert!(ky.edge(
        FLICKERWISP,
        ("Kaya, Spirits' Justice@Battlefield", trigger(0)),
        Some(AxisKey::Ltb),
    ));
}

/// CR 109.2: Gremlin Infestation's "When enchanted artifact is put into a graveyard" watches a
/// permanent die: Ashnod's Altar sacrifices an artifact creature.
#[test]
fn gi_an_enchanted_permanent_put_into_a_graveyard_dies() {
    let gi = on_battlefield(&["Gremlin Infestation", "Ashnod's Altar"]);
    assert!(gi.admitted(ALTAR.0, ALTAR.1));
    assert!(gi.edge(
        ALTAR,
        ("Gremlin Infestation@Battlefield", trigger(1)),
        Some(AxisKey::Death),
    ));
}

/// Ketramose, the New Dawn's "put into exile from graveyards and/or the battlefield" admits the
/// battlefield.
#[test]
fn ke_an_origin_list_naming_the_battlefield_watches_it() {
    let ke = on_battlefield(&["Ketramose, the New Dawn", "Flickerwisp"]);
    assert!(ke.edge(
        FLICKERWISP,
        ("Ketramose, the New Dawn@Battlefield", trigger(0)),
        Some(AxisKey::Ltb),
    ));
}

/// CR 603.6c: Soulcipher Board's "Whenever a creature card is put into your graveyard from
/// anywhere" and Oglor, Devoted Assistant's "Whenever a creature card is put into your graveyard
/// from your library or hand" differ only in origin: Ashnod's Altar's sacrifice ("Sacrifice a
/// creature: Add {C}{C}.") feeds the first and not the second.
#[test]
fn og_an_origin_list_without_the_battlefield_watches_no_battlefield_move() {
    let og = on_battlefield(&[
        "Soulcipher Board",
        "Oglor, Devoted Assistant",
        "Ashnod's Altar",
    ]);
    assert!(og.edge(
        ALTAR,
        ("Soulcipher Board@Battlefield", trigger(0)),
        Some(AxisKey::Death),
    ));
    let oglor = ("Oglor, Devoted Assistant@Battlefield", trigger(1));
    assert!(og.admitted(oglor.0, oglor.1));
    assert!(!og.edge(ALTAR, oglor, None));
}

/// CR 109.2: Man-o'-War's "When this creature enters, return target creature to its owner's hand."
/// returns a permanent, which feeds Warped Devotion's "Whenever a permanent is returned to a
/// player's hand, that player discards a card." and not Veteran Ghoulcaller's "Whenever a card in
/// your graveyard is put into your hand", whose description chooses in the graveyard. Flickerwisp
/// returning Man-o'-War gives its trigger a node.
#[test]
fn ctl_a_description_in_another_zone_watches_no_battlefield_move() {
    let ctl = on_battlefield(&[
        "Veteran Ghoulcaller",
        "Warped Devotion",
        "Man-o'-War",
        "Flickerwisp",
    ]);
    let man_o_war = ("Man-o'-War@Battlefield", trigger(0));
    assert!(ctl.admitted(man_o_war.0, man_o_war.1));
    assert!(ctl.edge(man_o_war, ("Warped Devotion@Battlefield", trigger(0)), None));
    let ghoulcaller = ("Veteran Ghoulcaller@Battlefield", trigger(0));
    assert!(ctl.admitted(ghoulcaller.0, ghoulcaller.1));
    assert!(!ctl.edge(man_o_war, ghoulcaller, None));
}

/// Flickerwisp's "exile another target permanent" never exiles Flickerwisp, so a lone Flickerwisp
/// does not feed its own "When this creature enters".
#[test]
fn fws_a_lone_flickerwisp_has_no_self_edge() {
    let fw = on_battlefield(&["Flickerwisp", "Syr Vondam, Sunstar Exemplar"]);
    assert!(fw.edge(
        FLICKERWISP,
        ("Syr Vondam, Sunstar Exemplar@Battlefield", trigger(1)),
        Some(AxisKey::Ltb),
    ));
    assert!(!fw.edge(FLICKERWISP, FLICKERWISP, None));
}

/// CR 603.2: an event matching any clause of a disjunctive trigger event matches that trigger
/// event, so a clause trigger's dies clause is fed by Ashnod's Altar's sacrifice.
fn dies_clause_fed_by_a_sacrifice(card: &str, slot: Slot) -> Read {
    let r = on_battlefield(&[card, "Ashnod's Altar"]);
    assert!(r.edge(
        ALTAR,
        (&format!("{card}@Battlefield"), slot),
        Some(AxisKey::Death)
    ));
    r
}

/// Scrap Trawler: "Whenever this creature dies or another artifact you control is put into a
/// graveyard from the battlefield".
#[test]
fn st_a_self_dies_clause_is_fed_by_a_sacrifice() {
    let st = dies_clause_fed_by_a_sacrifice("Scrap Trawler", trigger(0));
    assert!(st.admitted(ALTAR.0, ALTAR.1));
}

/// Syr Konrad, the Grim: "Whenever another creature dies, or a creature card is put into a
/// graveyard from anywhere other than the battlefield, or a creature card leaves your graveyard".
#[test]
fn sk_another_creature_dies_clause_is_fed_by_a_sacrifice() {
    let sk = dies_clause_fed_by_a_sacrifice("Syr Konrad, the Grim", trigger(0));
    assert!(sk.edge(
        ALTAR,
        ("Syr Konrad, the Grim@Battlefield", ability(0)),
        Some(AxisKey::Mana)
    ));
}

/// Dreadhound: "Whenever a creature dies or a creature card is put into a graveyard from a
/// library".
#[test]
fn dh_a_creature_dies_clause_is_fed_by_a_sacrifice() {
    let dh = dies_clause_fed_by_a_sacrifice("Dreadhound", trigger(1));
    assert!(dh.admitted(ALTAR.0, ALTAR.1));
}

/// Ultron the Annihilator: "Whenever another artifact is put into your graveyard from the
/// battlefield or an artifact card is put into your graveyard from anywhere other than the
/// battlefield": Ashnod's Altar sacrifices an artifact creature.
#[test]
fn ut_an_artifact_from_the_battlefield_clause_is_fed_by_a_sacrifice() {
    let ut = dies_clause_fed_by_a_sacrifice("Ultron the Annihilator", trigger(1));
    assert!(ut.admitted(ALTAR.0, ALTAR.1));
}

/// "Name Sticker" Goblin's "enters from anywhere other than a graveyard or exile" is fed by Elvish
/// Piper putting it onto the battlefield from hand.
#[test]
fn nsg_an_enters_clause_is_fed_by_an_entry_from_hand() {
    let nsg = on_battlefield(&["\"Name Sticker\" Goblin", "Elvish Piper"]);
    assert!(nsg.admitted("Elvish Piper@Battlefield", ability(0)));
    assert!(nsg.edge(
        ("Elvish Piper@Battlefield", ability(0)),
        ("\"Name Sticker\" Goblin@Battlefield", trigger(0)),
        Some(AxisKey::Etb),
    ));
}

/// The Lost and the Damned's "a land you control enters from anywhere other than your hand" is
/// fed by Flickerwisp returning an exiled Forest.
#[test]
fn tld_a_land_enters_clause_is_fed_by_a_return_from_exile() {
    let tld = on_battlefield(&["The Lost and the Damned", "Flickerwisp", "Forest"]);
    assert!(tld.admitted(FLICKERWISP.0, FLICKERWISP.1));
    assert!(tld.edge(
        FLICKERWISP,
        ("The Lost and the Damned@Battlefield", trigger(0)),
        Some(AxisKey::Etb),
    ));
}

/// Disa the Restless's "Whenever a Lhurgoyf permanent card is put into your graveyard from
/// anywhere other than the battlefield, put it onto the battlefield." watches no battlefield move.
/// Engine B models no discard or mill event, so no board feeds it; its parsed clause is pinned.
#[test]
fn di_a_clause_excluding_the_battlefield_watches_no_battlefield_move() {
    let face = db()
        .get_face_by_name("Disa the Restless")
        .expect("fixture has Disa the Restless");
    let [clause] = face.triggers[0].zone_change_clauses.as_slice() else {
        panic!("Disa's first trigger is one zone-change clause");
    };
    assert!(!clause.origin.matches_from(&Some(Zone::Battlefield)));
    assert!(clause.origin.matches_from(&Some(Zone::Hand)));
    assert!(
        matches!(&clause.valid_card, Some(TargetFilter::Typed(typed))
        if typed.type_filters.contains(&TypeFilter::Subtype("Lhurgoyf".to_string())))
    );
    let di = on_battlefield(&["Disa the Restless", "Ashnod's Altar"]);
    let disa = ("Disa the Restless@Battlefield", trigger(0));
    assert!(di.admitted(ALTAR.0, ALTAR.1));
    assert!(di.admitted(disa.0, disa.1));
    assert!(!di.edge(ALTAR, disa, None));
}
