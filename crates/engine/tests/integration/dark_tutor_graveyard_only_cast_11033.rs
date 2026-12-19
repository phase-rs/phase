//! Regression (issue #11033): Hela, Mistress of Darkness // Dark Tutor
//! (adventurer layout, MDD).
//!
//! Dark Tutor (Sorcery — Vengeance), verbatim Oracle text:
//!   "(Cast only from your graveyard. Then exile it.)
//!    Search your library for a card, put it into your hand or graveyard, then
//!    shuffle. You lose 3 life."
//!
//! The Vengeance spell type has no Comprehensive Rules entry, so the
//! parenthesis is the card's only statement of the rule. It lowers like
//! Haakon's exclusive permission (#10512): the face's own graveyard permission
//! plus `CastingRestriction::OnlyFromZones { [Graveyard], OwnGraveyard }`.
//! CR 715.3a: when casting an adventurer card as an Adventure, only the
//! alternative characteristics are evaluated to see if it can be cast, so the
//! face's restriction refuses the hand cast and its permission opens the
//! graveyard cast. The resolved spell is exiled ("Then exile it."), and nothing
//! on the card lets its owner cast Hela from exile.
//!
//! The card is built by `CardDatabase::from_mtgjson` from its printed MTGJSON
//! atomic record (inlined): it is not in the integration fixture.

use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    CastingPermission, CastingRestriction, ContinuousModification, Effect, FilterProp,
    StaticDefinition, TargetFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::CastingVariant;
use engine::types::game_state::{CastOfferKind, CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::{GraveyardPermissionPool, StaticMode};
use engine::types::zones::Zone;

use ManaType::{Black, Colorless};

const HELA: &str = "Hela, Mistress of Darkness";
const DARK_TUTOR: &str = "Dark Tutor";

const HELA_ATOMIC: &str = r#"{"data":{"Hela, Mistress of Darkness // Dark Tutor":[{"name":"Hela, Mistress of Darkness // Dark Tutor","faceName":"Hela, Mistress of Darkness","side":"a","layout":"adventure","manaCost":"{4}{B}{B}","manaValue":6.0,"colors":["B"],"colorIdentity":["B"],"type":"Legendary Creature — God Sorcerer Villain","types":["Creature"],"subtypes":["God","Sorcerer","Villain"],"supertypes":["Legendary"],"text":"Whenever a player loses life during your turn, you may create that many tapped 2/2 black Zombie creature tokens. Do this only once each turn.","power":"6","toughness":"6","identifiers":{"scryfallOracleId":"203f6f4a-1cf5-4ddc-b60f-676832eeff6b"}},{"name":"Hela, Mistress of Darkness // Dark Tutor","faceName":"Dark Tutor","side":"b","layout":"adventure","manaCost":"{1}{B}{B}","manaValue":6.0,"colors":["B"],"colorIdentity":["B"],"type":"Sorcery — Vengeance","types":["Sorcery"],"subtypes":["Vengeance"],"supertypes":[],"text":"(Cast only from your graveyard. Then exile it.)\nSearch your library for a card, put it into your hand or graveyard, then shuffle. You lose 3 life.","identifiers":{"scryfallOracleId":"203f6f4a-1cf5-4ddc-b60f-676832eeff6b"}}]}}"#;

/// Dark Tutor's printed cost: {1}{B}{B}.
const DARK_TUTOR_MANA: &[ManaType] = &[Black, Black, Colorless];
/// Hela's printed cost: {4}{B}{B}.
const HELA_MANA: &[ManaType] = &[Black, Black, Colorless, Colorless, Colorless, Colorless];
const BEARS: &str = "Grizzly Bears";
const HUMILITY: &str = "All creatures lose all abilities and have base power and toughness 1/1.";

fn hela_db() -> CardDatabase {
    let path = std::env::temp_dir().join(format!(
        "dark_tutor_11033_{}_{:?}.json",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::write(&path, HELA_ATOMIC).expect("write the atomic record");
    let db = CardDatabase::from_mtgjson(&path).expect("Hela atomic record parses");
    let _ = std::fs::remove_file(&path);
    db
}

/// Hela in P0's `zone`, three library cards, and P0's pool holding `mana`.
fn board(zone: Zone, mana: &[ManaType]) -> (GameRunner, ObjectId) {
    let db = hela_db();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Spare A", "Spare B", "Spare C"]);
    let hela = s.add_real_card(P0, HELA, zone, &db);
    s.with_mana_pool(
        P0,
        mana.iter()
            .map(|m| ManaUnit::new(*m, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), &db);
    assert_dark_tutor_parsed(&r, hela);
    (r, hela)
}

/// Reach guard: the parenthesis lowered onto the Adventure face — its zone
/// restriction and its own graveyard permission — and nothing onto Hela.
fn assert_dark_tutor_parsed(r: &GameRunner, id: ObjectId) {
    let obj = &r.state().objects[&id];
    assert_eq!(obj.name, HELA);
    assert!(
        obj.casting_restrictions.is_empty(),
        "Hela's own face has no zone rule"
    );
    let face = obj.back_face.as_ref().expect("reach: Dark Tutor face");
    assert_eq!(face.name, DARK_TUTOR);
    assert_eq!(
        face.casting_restrictions,
        vec![CastingRestriction::OnlyFromZones {
            zones: vec![Zone::Graveyard],
            pool: GraveyardPermissionPool::OwnGraveyard,
        }],
        "reach: the parenthesis lowers to OnlyFromZones([Graveyard], own graveyard)",
    );
    assert!(
        face.static_definitions.as_slice().iter().any(|s| matches!(
            s.mode,
            StaticMode::GraveyardCastPermission { .. }
        ) && s.affected
            == Some(TargetFilter::SelfRef)
            && s.active_zones == vec![Zone::Graveyard]),
        "reach: the parenthesis carries the face's own graveyard permission",
    );
    assert!(
        !face
            .abilities
            .iter()
            .any(|a| matches!(*a.effect, Effect::Unimplemented { .. })),
        "reach: Dark Tutor's spell ability parsed"
    );
}

fn cast_action(r: &GameRunner, id: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: id,
        card_id: r.state().objects[&id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

/// Whether the engine's legal-action surface offers a cast of `id`.
fn offered(r: &GameRunner, id: ObjectId) -> bool {
    engine::ai_support::legal_actions(r.state())
        .iter()
        .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

fn add_mana(r: &mut GameRunner, mana: &[ManaType]) {
    let pool = &mut r.state_mut().players[0].mana_pool;
    for m in mana {
        pool.add(ManaUnit::new(*m, ObjectId(0), false, vec![]));
    }
}

/// Pass priority until the stack resolves or a prompt interrupts it.
fn pass_until_prompt_or_empty(r: &mut GameRunner) {
    for _ in 0..8 {
        let passing = matches!(r.state().waiting_for, WaitingFor::Priority { .. })
            && !r.state().stack.is_empty();
        if !passing {
            return;
        }
        r.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("the stack must resolve or prompt");
}

/// CR 601.3 + CR 715.3a: Dark Tutor's restriction refuses the hand cast. With
/// only its cost available, Hela in hand is neither offered nor castable.
#[test]
fn dark_tutor_cannot_be_cast_from_hand() {
    let (mut r, hela) = board(Zone::Hand, DARK_TUTOR_MANA);
    assert!(
        !offered(&r, hela),
        "no cast of the card is offered from hand"
    );
    let result = r.act(cast_action(&r, hela));
    assert!(
        !matches!(
            r.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Adventure { .. },
                ..
            }
        ),
        "the Dark Tutor face must not be offered from hand; result = {result:?}, waiting_for = {:?}",
        r.state().waiting_for
    );
    assert_eq!(
        r.state().objects[&hela].zone,
        Zone::Hand,
        "the card stays in hand"
    );
    assert!(r.state().stack.is_empty(), "nothing reached the stack");
    assert_eq!(r.state().players[0].mana_pool.total(), 3, "no mana spent");
}

/// CR 715.3a: from hand only Hela can be cast. With both costs available, the
/// face choice lists Hela alone, a forced Dark Tutor choice is refused, and Hela
/// resolves.
#[test]
fn only_hela_casts_from_hand() {
    let mut mana = HELA_MANA.to_vec();
    mana.extend_from_slice(DARK_TUTOR_MANA);
    let (mut r, hela) = board(Zone::Hand, &mana);
    assert!(offered(&r, hela), "Hela is castable from hand");
    r.act(cast_action(&r, hela)).expect("start the hand cast");
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::CastOffer { player: P0, kind: CastOfferKind::Adventure { object_id, .. } }
                if object_id == hela
        ),
        "the face choice opens; waiting_for = {:?}",
        r.state().waiting_for
    );
    let creature_face = GameAction::ChooseAdventureFace { creature: true };
    assert_eq!(
        engine::ai_support::legal_actions(r.state()),
        vec![creature_face.clone()],
        "only Hela is castable from hand"
    );
    let mut forged = GameRunner::from_state(r.state().clone());
    assert!(
        forged
            .act(GameAction::ChooseAdventureFace { creature: false })
            .is_err(),
        "Dark Tutor can't be cast from hand"
    );
    assert!(forged.state().stack.is_empty(), "nothing reached the stack");
    assert_eq!(forged.state().objects[&hela].zone, Zone::Hand);

    r.act(creature_face).expect("cast Hela");
    assert_eq!(r.stack_names(), vec![HELA.to_string()]);
    pass_until_prompt_or_empty(&mut r);
    assert!(r.state().stack.is_empty());
    assert_eq!(r.state().objects[&hela].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&hela].name, HELA);
}

/// CR 601.3 + CR 715.3a: from its owner's graveyard only the Dark Tutor face is
/// offered; it resolves (search, lose 3 life) and is exiled, and Hela can't then
/// be cast from exile.
#[test]
fn dark_tutor_casts_from_graveyard_and_hela_stays_in_exile() {
    let (mut r, hela) = board(Zone::Graveyard, DARK_TUTOR_MANA);
    assert!(offered(&r, hela), "the graveyard cast is offered");

    r.act(cast_action(&r, hela))
        .expect("start the graveyard cast");
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::CastOffer { player: P0, kind: CastOfferKind::Adventure { object_id, .. } }
                if object_id == hela
        ),
        "the face choice opens; waiting_for = {:?}",
        r.state().waiting_for
    );
    let adventure_face = GameAction::ChooseAdventureFace { creature: false };
    assert_eq!(
        engine::ai_support::legal_actions(r.state()),
        vec![adventure_face.clone()],
        "only the Dark Tutor face is castable from the graveyard"
    );
    // Fund Hela's full cost on a clone so the refusal below is the zone rule,
    // not an unaffordable cost.
    let mut funded = GameRunner::from_state(r.state().clone());
    add_mana(&mut funded, HELA_MANA);
    assert_eq!(
        engine::ai_support::legal_actions(funded.state()),
        vec![adventure_face.clone()],
        "with Hela affordable, only Dark Tutor is offered from the graveyard"
    );
    assert!(
        funded
            .act(GameAction::ChooseAdventureFace { creature: true })
            .is_err(),
        "Hela can't be cast from the graveyard"
    );

    r.act(adventure_face).expect("cast Dark Tutor");
    let entry = r.state().stack.last().expect("Dark Tutor on the stack");
    assert_eq!(entry.id, hela);
    assert!(matches!(
        entry.kind,
        StackEntryKind::Spell {
            casting_variant: CastingVariant::Adventure,
            ..
        }
    ));
    assert_eq!(r.state().objects[&hela].name, DARK_TUTOR);
    assert!(
        r.state().players[0].mana_pool.is_empty(),
        "{{1}}{{B}}{{B}} paid"
    );

    let life_before = r.life(P0);
    pass_until_prompt_or_empty(&mut r);
    let WaitingFor::SearchChoice { cards, .. } = &r.state().waiting_for else {
        panic!(
            "Dark Tutor searches the library; waiting_for = {:?}",
            r.state().waiting_for
        );
    };
    let found = cards[0];
    r.act(GameAction::SelectCards { cards: vec![found] })
        .expect("choose the searched card");
    pass_until_prompt_or_empty(&mut r);
    assert!(r.state().stack.is_empty(), "Dark Tutor resolved");
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.life(P0), life_before - 3, "you lose 3 life");
    assert_ne!(
        r.state().objects[&found].zone,
        Zone::Library,
        "the searched card left the library"
    );

    // "Then exile it." — the resolved spell is exiled. Vengeance has no
    // Comprehensive Rules entry and the card states no follow-on cast, so Hela
    // can't be cast from exile.
    let exiled = &r.state().objects[&hela];
    assert_eq!(exiled.zone, Zone::Exile);
    assert_eq!(exiled.name, HELA);
    assert!(!exiled
        .casting_permissions
        .contains(&CastingPermission::AdventureCreature));
    add_mana(&mut r, HELA_MANA);
    assert!(!offered(&r, hela), "Hela is not castable from exile");
    assert!(
        r.act(cast_action(&r, hela)).is_err(),
        "a funded cast of Hela from exile is refused"
    );
    assert_eq!(r.state().objects[&hela].zone, Zone::Exile);
}

/// CR 113.6 + CR 604.1: Yixlid Jailer ("Cards in graveyards lose all
/// abilities.") strips the face's own graveyard permission: the cast is neither
/// offered nor accepted, and removing the Jailer reopens it.
#[test]
fn yixlid_jailer_stops_the_graveyard_cast() {
    let (mut r, hela) = board(Zone::Graveyard, DARK_TUTOR_MANA);
    assert!(offered(&r, hela), "reach: castable without the Jailer");

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let jailer = s
        .add_creature(P1, "Yixlid Jailer", 2, 1)
        .with_static_definition(
            StaticDefinition::continuous()
                .affected(TargetFilter::Typed(TypedFilter::card().properties(vec![
                    FilterProp::InZone {
                        zone: Zone::Graveyard,
                    },
                ])))
                .modifications(vec![ContinuousModification::RemoveAllAbilities]),
        )
        .id();
    let jail_state = {
        let mut state = r.state().clone();
        let donor = s.build();
        let mut obj = donor.state().objects[&jailer].clone();
        obj.id = ObjectId(9_000);
        state.battlefield.push_back(obj.id);
        state.objects.insert(obj.id, obj);
        state
    };
    let mut jailed = GameRunner::from_state(jail_state);
    assert!(
        !offered(&jailed, hela),
        "the cast is not offered under Jailer"
    );
    assert!(
        jailed.act(cast_action(&jailed, hela)).is_err()
            || !matches!(
                jailed.state().waiting_for,
                WaitingFor::CastOffer {
                    kind: CastOfferKind::Adventure { .. },
                    ..
                }
            ),
        "the cast is not accepted under Jailer"
    );
    assert_eq!(jailed.state().objects[&hela].zone, Zone::Graveyard);
    let _ = &mut r;
}

/// CR 109.2: Humility ("All creatures lose all abilities...") names a bare card
/// type, which means battlefield permanents; it can't strip Dark Tutor's
/// Adventure face's graveyard permission, so Dark Tutor is still offered and
/// castable from the graveyard.
#[test]
fn humility_does_not_stop_the_graveyard_cast() {
    let db = hela_db();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Spare A", "Spare B", "Spare C"]);
    let hela = s.add_real_card(P0, HELA, Zone::Graveyard, &db);
    // Humility is an enchantment: its creature filter excludes itself, so its
    // RemoveAllAbilities stays active instead of switching itself off.
    let _humility = s.add_enchantment_from_oracle(P1, "Humility", HUMILITY).id();
    let bears = s.add_creature(P0, BEARS, 2, 2).id();
    s.with_mana_pool(
        P0,
        DARK_TUTOR_MANA
            .iter()
            .map(|m| ManaUnit::new(*m, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), &db);
    assert_dark_tutor_parsed(&r, hela);
    // Humility is active: Bears (2/2) is stripped to a 1/1. If Humility had
    // been a creature matching its own filter it would have removed its own
    // ability and Bears would stay 2/2.
    r.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(r.state_mut());
    let bears = &r.state().objects[&bears];
    assert_eq!(
        bears.power(Reader::Outside),
        Some(1),
        "Humility sets base power 1/1"
    );
    assert_eq!(
        bears.toughness(Reader::Outside),
        Some(1),
        "Humility sets base toughness 1/1"
    );
    // Dark Tutor is offered and castable from the graveyard under Humility.
    assert!(offered(&r, hela), "Dark Tutor is offered under Humility");
    let life_before = r.life(P0);
    let adventure_face = GameAction::ChooseAdventureFace { creature: false };
    r.act(cast_action(&r, hela))
        .expect("start the graveyard cast");
    assert_eq!(
        engine::ai_support::legal_actions(r.state()),
        vec![adventure_face.clone()],
        "only Dark Tutor is offered under Humility"
    );
    r.act(adventure_face).expect("cast Dark Tutor");
    pass_until_prompt_or_empty(&mut r);
    let WaitingFor::SearchChoice { cards, .. } = &r.state().waiting_for else {
        panic!(
            "Dark Tutor searches the library; waiting_for = {:?}",
            r.state().waiting_for
        )
    };
    let found = cards[0];
    r.act(GameAction::SelectCards { cards: vec![found] })
        .expect("choose the searched card");
    pass_until_prompt_or_empty(&mut r);
    assert!(r.state().stack.is_empty(), "Dark Tutor resolved");
    assert_eq!(
        r.state().objects[&hela].zone,
        Zone::Exile,
        "Dark Tutor is exiled"
    );
    assert_eq!(r.life(P0), life_before - 3, "you lose 3 life");
}

/// CR 601.3: without its cost, the graveyard cast is not offered — the offer is
/// the face's real castability, not the permission alone. Completing the cost
/// opens it.
#[test]
fn dark_tutor_graveyard_cast_needs_its_cost() {
    let (mut r, hela) = board(Zone::Graveyard, &[Black, Black]);
    assert!(
        !offered(&r, hela),
        "an unaffordable Dark Tutor is not offered"
    );
    add_mana(&mut r, &[Colorless]);
    assert!(
        offered(&r, hela),
        "with {{1}}{{B}}{{B}} the graveyard cast is offered"
    );
}
