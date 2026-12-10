use std::collections::HashMap;

use draft_core::types::AcceptedPhysicalCopy;
use engine::database::{CardDatabase, ComboTable};
use engine::game::bracket_estimate::estimate_bracket;
use engine::game::deck_loading::{
    bind_trusted_deck_printings, normalize_deck_printings, round_trip_name, DeckEntry,
    PlayerDeckPayload, TrustedPrintingPosition,
};
use engine::game::ComboDeclaration;
use engine::types::card_printing::{deck_face_identity, DeckPrinting, DeckSection};
use engine::types::format::CompanionSlot;
use tracing::warn;

use crate::protocol::DeckData;

fn resolve_entries(
    db: &CardDatabase,
    names: &[String],
    section: &str,
) -> (Vec<DeckEntry>, Vec<String>) {
    // Count copies while recording first-appearance order. Iterating the
    // `counts` HashMap directly (as before) produced the resolved `entries`
    // and the `missing` list in a randomized, run-to-run order, which is a
    // reproducibility hazard for a seeded engine. Resolve in deterministic
    // input order instead.
    let mut counts: HashMap<&str, u32> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    for name in names {
        let count = counts.entry(name.as_str()).or_insert(0);
        if *count == 0 {
            order.push(name.as_str());
        }
        *count += 1;
    }

    let mut entries = Vec::new();
    let mut missing = Vec::new();

    for name in order {
        match db.get_face_by_name(name) {
            Some(face) => {
                // CR 202.3d + CR 709.4b: build through the engine's single
                // authority so a split card in a server-resolved deck carries the
                // combined off-stack mana value override, matching the in-engine
                // resolver. A direct `DeckEntry { card: face.clone(), .. }` here
                // skipped the override, so server-side companion checks
                // (Keruga / Lurrus / Obosh) read only the submitted face's value.
                entries.push(DeckEntry::from_resolved_face(db, face, counts[name]));
            }
            None => {
                missing.push(format!("{section}:{name}"));
            }
        }
    }

    (entries, missing)
}

/// Resolve a DeckData (card name strings) into a typed PlayerDeckPayload using a CardDatabase.
/// Groups duplicate names into a single DeckEntry with aggregated count.
/// Returns Err listing unresolvable card names if any lookup fails.
pub fn resolve_deck(
    db: &CardDatabase,
    combos: &ComboTable,
    deck: &DeckData,
) -> Result<PlayerDeckPayload, String> {
    let mut payload = resolve_deck_entries(db, combos, deck)?;
    normalize_deck_printings(db, &mut payload);
    Ok(payload)
}

fn resolve_deck_entries(
    db: &CardDatabase,
    combos: &ComboTable,
    deck: &DeckData,
) -> Result<PlayerDeckPayload, String> {
    let list = engine::game::deck_loading::PlayerDeckList::from(deck.clone());
    let estimated_bracket_tier = estimate_bracket(&list, db, combos).map(|estimate| estimate.tier);
    let (main_deck, mut missing) = resolve_entries(db, &deck.main_deck, "main");
    let (sideboard, mut sideboard_missing) = resolve_entries(db, &deck.sideboard, "sideboard");
    missing.append(&mut sideboard_missing);
    let (commander, mut commander_missing) = resolve_entries(db, &deck.commander, "commander");
    missing.append(&mut commander_missing);
    let (companion, mut companion_missing) = resolve_entries(db, &deck.companion, "companion");
    missing.append(&mut companion_missing);
    let (attraction_deck, mut attraction_missing) =
        resolve_entries(db, &deck.attraction_deck, "attraction_deck");
    missing.append(&mut attraction_missing);
    let (planar_deck, mut planar_missing) = resolve_entries(db, &deck.planar_deck, "planar_deck");
    missing.append(&mut planar_missing);
    let (scheme_deck, mut scheme_missing) = resolve_entries(db, &deck.scheme_deck, "scheme_deck");
    missing.append(&mut scheme_missing);
    let (contraption_deck, mut contraption_missing) =
        resolve_entries(db, &deck.contraption_deck, "contraption_deck");
    missing.append(&mut contraption_missing);
    let (signature_spell, mut sig_missing) =
        resolve_entries(db, &deck.signature_spell, "signature_spell");
    missing.append(&mut sig_missing);

    if !missing.is_empty() {
        missing.sort();
        warn!(
            missing_count = missing.len(),
            "deck contains unresolvable card names"
        );
        return Err(format!("Unresolvable card names: {}", missing.join(", ")));
    }

    Ok(PlayerDeckPayload {
        main_deck,
        sideboard,
        commander,
        companion,
        attraction_deck,
        planar_deck,
        scheme_deck,
        contraption_deck,
        signature_spell,
        sticker_sheets: deck.sticker_sheets.clone(),
        bracket_tier: deck.bracket_tier,
        estimated_bracket_tier,
        printings: deck.printings.clone(),
        sleeve: deck.sleeve,
        printing_entry_names: Vec::new(),
    })
}

/// Resolve trusted Limited slots in submitted order. The inclusive sideboard
/// still backs the designation at load, but printing ordinals describe its residual copies.
pub fn resolve_deck_with_trusted_printings(
    db: &CardDatabase,
    combos: &ComboTable,
    deck: &DeckData,
    main_slots: &[Option<AcceptedPhysicalCopy>],
    sideboard_slots: &[AcceptedPhysicalCopy],
    companion_index: Option<usize>,
) -> Result<PlayerDeckPayload, String> {
    let mut payload = resolve_deck_entries(db, combos, deck)?;
    let mut positions = Vec::new();
    append_trusted_positions(
        db,
        DeckSection::MainDeck,
        &mut payload.main_deck,
        &deck.main_deck,
        main_slots.iter().map(Option::as_ref),
        None,
        &mut positions,
    )?;
    if sideboard_slots.len() != deck.sideboard.len() {
        return Err("Trusted copy count does not match submitted sideboard".into());
    }
    let companion = companion_index
        .map(|index| {
            sideboard_slots
                .get(index)
                .ok_or("Invalid trusted companion index")
        })
        .transpose()?;
    append_trusted_positions(
        db,
        DeckSection::Companion,
        &mut payload.companion,
        &deck.companion,
        companion.into_iter().map(Some),
        None,
        &mut positions,
    )?;
    append_trusted_positions(
        db,
        DeckSection::Sideboard,
        &mut payload.sideboard,
        &deck.sideboard,
        sideboard_slots.iter().map(Some),
        companion_index,
        &mut positions,
    )?;
    bind_trusted_deck_printings(db, &mut payload, CompanionSlot::LimitedPool, positions)?;
    Ok(payload)
}

fn append_trusted_positions<'a>(
    db: &CardDatabase,
    section: DeckSection,
    resolved: &mut Vec<DeckEntry>,
    names: &[String],
    mut slots: impl Iterator<Item = Option<&'a AcceptedPhysicalCopy>>,
    excluded_index: Option<usize>,
    positions: &mut Vec<TrustedPrintingPosition>,
) -> Result<(), String> {
    // The engine consumes one printing stream per resolved face. Coalesce
    // aliases before binding, retaining the first occurrence of each face.
    let mut entries = HashMap::new();
    let mut grouped: Vec<DeckEntry> = Vec::new();
    for entry in resolved.iter() {
        let next_index = grouped.len();
        let (index, _) = *entries
            .entry(deck_face_identity(&entry.card))
            .or_insert((next_index, 0));
        if index == next_index {
            grouped.push(entry.clone());
        } else {
            grouped[index].count += entry.count;
        }
    }
    for (index, name) in names.iter().enumerate() {
        let copy = slots
            .next()
            .ok_or("Trusted copy count does not match submitted section")?;
        let face = db.get_face_by_name(name).ok_or("Missing resolved card")?;
        let (entry_index, ordinal) = entries
            .get_mut(&deck_face_identity(face))
            .ok_or("Missing trusted printing entry")?;
        if let Some(copy) = copy {
            let copy_face = db
                .get_face_by_name(&copy.name)
                .ok_or("Missing trusted card")?;
            if deck_face_identity(face) != deck_face_identity(copy_face) {
                return Err("Trusted copy does not match submitted card".into());
            }
            if Some(index) == excluded_index {
                continue;
            }
            if let Some(printing) = &copy.printing {
                positions.push(TrustedPrintingPosition {
                    entry_index: *entry_index,
                    ordinal: *ordinal,
                    row: DeckPrinting {
                        section,
                        name: copy.name.clone(),
                        count: 1,
                        printing: printing.clone(),
                    },
                });
            }
        }
        *ordinal += 1;
    }
    if slots.next().is_some() {
        return Err("Trusted copy count does not match submitted section".into());
    }
    *resolved = grouped;
    Ok(())
}

fn expand_entries(db: &CardDatabase, entries: &[DeckEntry]) -> Vec<String> {
    entries
        .iter()
        .flat_map(|entry| {
            std::iter::repeat_n(round_trip_name(db, &entry.card), entry.count as usize)
        })
        .collect()
}

/// The inverse of [`resolve_deck`], for the seats whose submitted name list was
/// never retained. Lives beside its forward twin because the two must agree
/// about `DeckData`'s field set, and is an exhaustive struct literal so a new
/// field is a build error here rather than a silently defaulted one.
///
/// The guarantee is *re-resolves to the same cards*, not *reproduces the
/// submitted spelling*: names are canonical and case-folded duplicates
/// coalesce, so the recovered list is a fixed point from the first pass on.
pub fn deck_data_from_payload(db: &CardDatabase, payload: &PlayerDeckPayload) -> DeckData {
    DeckData {
        main_deck: expand_entries(db, &payload.main_deck),
        sideboard: expand_entries(db, &payload.sideboard),
        commander: expand_entries(db, &payload.commander),
        companion: expand_entries(db, &payload.companion),
        attraction_deck: expand_entries(db, &payload.attraction_deck),
        planar_deck: expand_entries(db, &payload.planar_deck),
        scheme_deck: expand_entries(db, &payload.scheme_deck),
        contraption_deck: expand_entries(db, &payload.contraption_deck),
        signature_spell: expand_entries(db, &payload.signature_spell),
        // Preserve the full registration for the engine's pregame sheet selection.
        sticker_sheets: payload.sticker_sheets.clone(),
        // Decides `validate_cedh_bracket`, which `start_game` runs whenever an
        // AI seat is at cEDH difficulty.
        bracket_tier: payload.bracket_tier,
        // `DeckData` is the submitted declaration wire type, not an estimator-result
        // carrier. A subsequent resolve recomputes the floor from the complete list.
        // `PlayerDeckPayload` deliberately does not carry this deck-building answer.
        combo_declaration: ComboDeclaration::Undeclared,
        // Display-only (CR 203.1 + CR 206.1): carried so a restored or re-paired
        // seat keeps the owner's printing choices.
        sleeve: payload.sleeve,
        printings: payload.printings.clone(),
    }
}

#[cfg(test)]
pub(crate) fn purchase_test_companion(
    state: engine::types::game_state::GameState,
    owner: engine::types::player::PlayerId,
    name: &str,
) -> engine::types::card_printing::CardPrinting {
    use engine::game::{apply, scenario::GameRunner};
    use engine::types::{
        actions::{GameAction, MulliganChoice},
        game_state::{CompanionChoiceSource, CompanionDeclaration, WaitingFor},
        identifiers::ObjectId,
        mana::{ManaType, ManaUnit},
        phase::Phase,
        zones::Zone,
    };

    let mut runner = GameRunner::from_state(state);
    let WaitingFor::CompanionReveal {
        player,
        eligible_companions,
    } = &runner.state().waiting_for
    else {
        panic!("expected a dedicated companion offer");
    };
    assert_eq!(*player, owner);
    let offered = eligible_companions
        .iter()
        .find(|choice| choice.name == name && choice.source == CompanionChoiceSource::Dedicated)
        .expect("eligible dedicated companion")
        .clone();
    runner
        .act(GameAction::DeclareCompanion {
            choice: CompanionDeclaration::Reveal(offered),
        })
        .unwrap();
    for player in runner
        .state()
        .players
        .iter()
        .map(|player| player.id)
        .collect::<Vec<_>>()
    {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::MulliganDecision { ref pending, .. } if pending.iter().any(|entry| entry.player == player))
        );
        apply(
            runner.state_mut(),
            player,
            GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
        )
        .unwrap();
    }
    runner.advance_to_phase(Phase::PreCombatMain);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == owner)
    );
    for _ in 0..3 {
        runner.state_mut().players[owner.0 as usize]
            .mana_pool
            .add(ManaUnit::new(ManaType::White, ObjectId(999), false, vec![]));
    }
    assert!(engine::game::companion::can_activate_companion(
        runner.state(),
        owner
    ));
    let incoming = ObjectId(runner.state().next_object_id);
    runner.act(GameAction::CompanionToHand).unwrap();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == owner)
    );
    assert!(runner.state().stack.is_empty());
    let object = &runner.state().objects[&incoming];
    assert_eq!(
        (object.owner, object.zone, object.name.as_str()),
        (owner, Zone::Hand, name)
    );
    let printing = object
        .printing
        .get()
        .as_deref()
        .expect("purchased companion stamp");
    assert_eq!(object.base_printing.get().as_deref(), Some(printing));
    printing.clone()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use engine::database::{
        ComboEntry, ComboFilterCounts, ComboOmission, ComboOutcome, ComboPiece, ComboPieceZone,
        ComboProvenance, ComboRelevance, ComboResource, ComboSetup, ComboTableDoc,
    };
    use engine::game::bracket_estimate::CommanderBracketTier;
    use engine::types::card_printing::{CardPrinting, DeckPrinting, DeckSection};
    use serde_json::{json, Value};

    fn deck(main: &[&str], sideboard: &[&str], commander: &[&str]) -> DeckData {
        fn v(s: &[&str]) -> Vec<String> {
            s.iter().map(|x| x.to_string()).collect()
        }
        DeckData {
            main_deck: v(main),
            sideboard: v(sideboard),
            commander: v(commander),
            ..Default::default()
        }
    }

    #[test]
    fn trusted_companion_position_uses_the_designated_physical_occurrence() {
        use engine::game::deck_loading::{load_deck_into_state, DeckPayload};
        use engine::game::start_game_with_starting_player;
        use engine::types::card_printing::{CardFinish, FoilTreatment};
        use engine::types::format::FormatConfig;
        use engine::types::game_state::GameState;
        use engine::types::player::PlayerId;

        const GYRUDA: &str = "Gyruda, Doom of Depths";
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap();
        let combos = ComboTable::default();
        let source = DeckData {
            main_deck: vec!["Forest".into(); 40],
            sideboard: vec![GYRUDA.into(); 2],
            companion: vec![GYRUDA.into()],
            ..Default::default()
        };
        let finishes = [
            CardFinish::Foil(FoilTreatment::Standard),
            CardFinish::Nonfoil,
        ];
        let prints = finishes.map(|finish| {
            let mut printing = CardPrinting::owner("IKO", "221");
            printing.finish = Some(json!(finish));
            printing
        });
        let copies = std::array::from_fn::<_, 2, _>(|index| AcceptedPhysicalCopy {
            instance_id: format!("gyruda-{index}"),
            name: GYRUDA.into(),
            printing: Some(prints[index].clone()),
        });
        let main_slots = vec![None; 40];
        let opponent = resolve_deck_with_trusted_printings(
            &db,
            &combos,
            &DeckData {
                main_deck: vec!["Forest".into(); 40],
                ..Default::default()
            },
            &main_slots,
            &[],
            None,
        )
        .unwrap();
        for designated in [0, 1] {
            let player = resolve_deck_with_trusted_printings(
                &db,
                &combos,
                &source,
                &main_slots,
                &copies,
                Some(designated),
            )
            .unwrap();
            let mut state = GameState::new(FormatConfig::limited(), 2, 42);
            load_deck_into_state(
                &mut state,
                &DeckPayload {
                    player,
                    opponent: opponent.clone(),
                    ..Default::default()
                },
            );
            let pool = &state.deck_pools[0];
            let record = pool.printings.get().as_deref().unwrap();
            let [dedicated] = pool.current_companion.as_slice() else {
                panic!("the accepted index reserves one dedicated entry");
            };
            let [residual] = pool.current_sideboard.as_slice() else {
                panic!("the other copy remains in the sideboard");
            };
            assert_eq!(dedicated.count, 1);
            assert_eq!(residual.count, 1);
            assert_eq!(
                record.printing_of(DeckSection::Companion, &dedicated.card, 0),
                Some(&prints[designated])
            );
            let residual = record
                .printing_of(DeckSection::Sideboard, &residual.card, 0)
                .expect("the opposite twin remains stamped");
            assert_eq!(
                serde_json::to_value(residual).unwrap()["resolved_finish"],
                json!(finishes[1 - designated])
            );
            assert_eq!(residual, &prints[1 - designated]);
            state.waiting_for =
                start_game_with_starting_player(&mut state, PlayerId(0)).waiting_for;
            let purchased = purchase_test_companion(state, PlayerId(0), GYRUDA);
            assert_eq!(
                serde_json::to_value(&purchased).unwrap()["resolved_finish"],
                json!(finishes[designated])
            );
            assert_eq!(purchased, prints[designated]);
        }
        assert!(resolve_deck_with_trusted_printings(
            &db,
            &combos,
            &source,
            &main_slots,
            &copies,
            Some(2),
        )
        .is_err());
    }

    #[test]
    fn trusted_slot_rows_bind_only_canonical_and_uncovered_capacity() {
        use engine::game::deck_loading::{load_deck_into_state, DeckPayload};
        use engine::types::{
            format::FormatConfig,
            game_state::{GameState, RandomDraw},
            player::PlayerId,
        };

        let basic = |name: &str, oracle_id: &str| {
            let mut face = card(name);
            face["mana_cost"] = json!({"type": "NoCost"});
            face["card_type"] = json!({
                "supertypes": ["Basic"], "core_types": ["Land"], "subtypes": [name],
            });
            face["scryfall_oracle_id"] = json!(oracle_id);
            face
        };
        let db = db_from_values(&[
            (
                "forest",
                basic("Forest", "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6"),
            ),
            (
                "island",
                basic("Island", "b2c6aa39-2d2a-459c-a555-fb48ba993373"),
            ),
        ]);
        let combos = ComboTable::default();
        let main = DeckSection::MainDeck;
        let mut foil = CardPrinting::owner("otj", "276");
        foil.finish = Some(json!({"foil": "standard"}));
        let art = CardPrinting::owner("m21", "274");
        let physical = AcceptedPhysicalCopy {
            instance_id: "opened-forest".into(),
            name: "Forest".into(),
            printing: Some(foil.clone()),
        };
        let mut source = deck(&["Forest", "forest", "Forest"], &[], &[]);
        let mut forged = DeckPrinting {
            section: main,
            name: "Forest".into(),
            count: 1,
            printing: art.clone(),
        };
        forged.printing.finish = Some(json!("etched"));
        source.printings = vec![
            DeckPrinting {
                name: "Unresolvable".into(),
                ..forged.clone()
            },
            forged,
            DeckPrinting {
                section: main,
                name: "Forest".into(),
                count: 4,
                printing: CardPrinting::owner("m21", "272"),
            },
        ];

        use rand::seq::SliceRandom;

        let stamps = |payload: PlayerDeckPayload| {
            let mut placement = [0, 1, 2];
            let mut placement_state = GameState::new(FormatConfig::freeform(), 2, 4910);
            placement.shuffle(placement_state.rng.draw(RandomDraw::Placement));
            let mut state = GameState::new(FormatConfig::freeform(), 2, 4910);
            load_deck_into_state(
                &mut state,
                &DeckPayload {
                    player: payload,
                    ..Default::default()
                },
            );
            let mut objects: Vec<_> = state
                .objects
                .values()
                .filter(|object| object.owner == PlayerId(0) && object.name == "Forest")
                .collect();
            objects.sort_by_key(|object| object.id.0);
            assert_eq!(objects.len(), placement.len());
            let mut stamps = [None, None, None];
            for (object, ordinal) in objects.into_iter().zip(placement) {
                assert_eq!(object.printing.get(), object.base_printing.get());
                let printing = object
                    .printing
                    .get()
                    .as_deref()
                    .expect("Forest has automatic art");
                if printing.automatic_art_catalog_version.is_none() {
                    stamps[ordinal] = Some(printing.clone());
                }
            }
            stamps
        };
        let legacy_art = CardPrinting::owner("m21", "272");
        for foil_slot in [0, 2] {
            let mut slots = [None, None, None];
            slots[foil_slot] = Some(physical.clone());

            let resolve = |source: &DeckData| {
                resolve_deck_with_trusted_printings(&db, &combos, source, &slots, &[], None)
                    .unwrap()
            };
            let mut expected = [Some(art.clone()), Some(legacy_art.clone()), None];
            if foil_slot == 0 {
                expected.rotate_right(1);
            }
            expected[foil_slot] = Some(foil.clone());
            assert_eq!(
                stamps(resolve(&source)),
                expected,
                "canonical foil and residual owner art must follow submitted slots"
            );

            let bare = DeckData {
                printings: vec![],
                ..source.clone()
            };
            let actual = stamps(resolve(&bare));
            let mut expected = [None, None, None];
            expected[foil_slot] = Some(foil.clone());
            assert_eq!(actual, expected, "holes preserve original ordinals");

            let position = |entry_index, ordinal, section, name: &str| TrustedPrintingPosition {
                entry_index,
                ordinal,
                row: DeckPrinting {
                    section,
                    name: name.into(),
                    count: 1,
                    printing: foil.clone(),
                },
            };
            let mut resolved = resolve_deck_entries(&db, &combos, &bare).unwrap();
            for invalid in [
                vec![position(2, 0, main, "Forest")],
                vec![position(0, 2, main, "Forest")],
                vec![position(0, 0, DeckSection::Unknown, "Forest")],
                vec![position(0, 0, main, "Island")],
                vec![
                    position(0, 0, main, "Forest"),
                    position(0, 0, main, "Forest"),
                ],
            ] {
                assert!(bind_trusted_deck_printings(
                    &db,
                    &mut resolved,
                    CompanionSlot::LimitedPool,
                    invalid
                )
                .is_err());
            }
        }

        let sideboard_source = DeckData {
            sideboard: vec!["Forest".into(), "Forest".into()],
            ..source.clone()
        };
        let sideboard_slots = [
            AcceptedPhysicalCopy {
                instance_id: "bare-forest".into(),
                printing: None,
                ..physical.clone()
            },
            physical,
        ];
        let payload = resolve_deck_with_trusted_printings(
            &db,
            &combos,
            &sideboard_source,
            &[None, None, None],
            &sideboard_slots,
            None,
        )
        .unwrap();
        let mut state = GameState::new(FormatConfig::limited(), 2, 4910);
        load_deck_into_state(
            &mut state,
            &DeckPayload {
                player: payload,
                ..Default::default()
            },
        );
        let pool = &state.deck_pools[0];
        assert_eq!(pool.current_sideboard[0].count, 2);
        let record = pool.printings.get().as_ref().unwrap();
        let side = DeckSection::Sideboard;
        let face = &pool.current_sideboard[0].card;
        assert_eq!(record.printing_of(side, face, 1), Some(&foil));
        assert_eq!(record.printing_of(side, face, 0), None);

        let virtual_payload = resolve_deck_with_trusted_printings(
            &db,
            &combos,
            &source,
            &[None, None, None],
            &[],
            None,
        )
        .unwrap();
        assert_eq!(
            stamps(virtual_payload),
            [
                Some(art.clone()),
                Some(legacy_art.clone()),
                Some(legacy_art.clone())
            ]
        );

        source.printings = vec![DeckPrinting {
            section: main,
            name: "Forest".into(),
            count: 1,
            printing: art.clone(),
        }];
        let dense = resolve_deck(&db, &combos, &source).unwrap();
        assert!(dense
            .printing_entry_names
            .iter()
            .all(|binding| binding.row_positions.is_none()));
        assert_eq!(stamps(dense), [Some(art), None, None]);
    }

    // Pre-existing P1 measured on fb7d812da, seed 4910, before loader edits.
    // Both submitted-header and inverse-header replay differ from server live:
    // (id == card_id, live oracle, replay oracle), with live/base printing None
    // on both sides: (1, Forest, Island), (2, Island, Forest),
    // (3, Island, Forest), (4, Forest, Island), (9, Forest, Island),
    // (11, Forest, Island), (12, Island, Forest), (15, Island, Forest).
    // Oracle strings above have the fixture prefix "oracle-". This diagnostic
    // records inherited ordering, not an expected-failure regression contract.
    #[test]
    fn phase10_preexisting_p1_diagnostic() {
        use engine::game::deck_loading::{
            load_and_hydrate_decks, DeckList, DeckPayload, PlayerDeckList,
        };
        use engine::game::engine::start_game_with_starting_player;
        use engine::game::replay::reconstruct_initial_state;
        use engine::types::{
            format::FormatConfig, game_state::GameState, player::PlayerId, replay::ReplayHeader,
        };
        use std::sync::Arc;
        let db = Arc::new(db_from(&["Forest", "Island"]));
        let source = deck(
            &[
                "Forest", "Island", "forest", "Forest", "Island", "forest", "Forest", "Island",
            ],
            &[],
            &[],
        );
        for annotations in [
            vec![],
            vec![
                selected(DeckSection::MainDeck, "Forest", 2, "P1-A"),
                selected(DeckSection::MainDeck, "Forest", 3, "P1-B"),
            ],
        ] {
            let mut source = source.clone();
            source.printings = annotations;
            let resolved = resolve_deck(&db, &ComboTable::default(), &source).expect("resolves");
            assert_eq!(
                resolved
                    .main_deck
                    .iter()
                    .map(|e| (e.card.name.as_str(), e.count))
                    .collect::<Vec<_>>(),
                [("Forest", 3), ("Island", 3), ("Forest", 2)]
            );
            let payload = DeckPayload {
                player: resolved.clone(),
                opponent: resolved.clone(),
                ..Default::default()
            };
            let mut live = GameState::new(FormatConfig::freeform(), 2, 4910);
            load_and_hydrate_decks(&mut live, &payload, Some(&db));
            let result = start_game_with_starting_player(&mut live, PlayerId(0));
            assert!(matches!(
                result.disposition,
                engine::types::game_state::ActionDisposition::Applied
            ));
            assert_eq!(
                live.players
                    .iter()
                    .map(|p| p.hand.len())
                    .collect::<Vec<_>>(),
                [7, 7]
            );
            assert_eq!(
                live.objects.values().filter(|o| o.name == "Forest").count(),
                10
            );
            assert_eq!(
                live.objects.values().filter(|o| o.name == "Island").count(),
                6
            );
            let reading = |s: &GameState| {
                let mut rows: Vec<_> = s
                    .objects
                    .values()
                    .map(|o| {
                        (
                            o.id.0,
                            o.card_id.0,
                            o.printed_ref.as_ref().unwrap().oracle_id.clone(),
                            o.printing.get().clone(),
                            o.base_printing.get().clone(),
                        )
                    })
                    .collect();
                rows.sort_by_key(|r| r.0);
                rows
            };
            for (label, input) in [
                ("submitted", source.clone()),
                ("inverse", deck_data_from_payload(&db, &resolved)),
            ] {
                let seat = PlayerDeckList {
                    main_deck: input.main_deck,
                    printings: input.printings,
                    ..Default::default()
                };
                let header = ReplayHeader {
                    format_config: FormatConfig::freeform(),
                    match_config: Default::default(),
                    player_count: 2,
                    first_player: Some(0),
                    seed: 4910,
                    deck_data: Some(DeckList {
                        player: seat.clone(),
                        opponent: seat,
                        ..Default::default()
                    }),
                };
                let decoded =
                    serde_json::from_str(&serde_json::to_string(&header).unwrap()).unwrap();
                let replay = reconstruct_initial_state(&decoded, Some(&db), &ComboTable::default())
                    .expect("replay");
                assert_eq!(
                    replay
                        .players
                        .iter()
                        .map(|p| p.hand.len())
                        .collect::<Vec<_>>(),
                    [7, 7]
                );
                let multiset = |state: &GameState| {
                    let mut rows: Vec<_> = state
                        .objects
                        .values()
                        .map(|object| {
                            assert_eq!(object.printing.get(), object.base_printing.get());
                            (
                                object.printed_ref.as_ref().unwrap().oracle_id.clone(),
                                object.printing.get().as_ref().map(|p| p.set_code.clone()),
                            )
                        })
                        .collect();
                    rows.sort();
                    rows
                };
                assert_eq!(multiset(&live), multiset(&replay));
                assert_eq!(
                    live.objects
                        .values()
                        .filter(|o| o.printing.get().is_some())
                        .count(),
                    if source.printings.is_empty() { 0 } else { 10 }
                );
                let differing: Vec<_> = reading(&live)
                    .into_iter()
                    .zip(reading(&replay))
                    .filter(|(a, b)| a != b)
                    .collect();
                println!(
                    "P1 {label} annotated={}: {differing:?}",
                    !source.printings.is_empty()
                );
            }
        }
    }
    #[test]
    fn resolve_deck_preserves_selected_sticker_sheets() {
        let db = db_from(&["Forest"]);
        let mut deck = deck(&["Forest"], &[], &[]);
        deck.sticker_sheets = vec![
            "Vampire Champion Fury".to_string(),
            "Wild Ogre Bupkis".to_string(),
        ];

        let payload = resolve_deck(&db, &ComboTable::default(), &deck).expect("deck resolves");
        assert_eq!(payload.sticker_sheets, deck.sticker_sheets);
    }

    /// One Forest annotation in the main deck: a fixed point of any later
    /// normalization (a resolvable name, a section that holds it, a count within
    /// the deck's).
    fn forest_printing() -> DeckPrinting {
        DeckPrinting {
            section: DeckSection::MainDeck,
            name: "Forest".to_string(),
            count: 1,
            printing: CardPrinting::owner("lea", "294"),
        }
    }

    #[test]
    fn resolve_deck_carries_the_printings_sidecar() {
        let db = db_from(&["Forest"]);
        let mut deck = deck(&["Forest"], &[], &[]);
        deck.printings = vec![forest_printing()];

        let payload = resolve_deck(&db, &ComboTable::default(), &deck).expect("deck resolves");
        // Reach guard: the deck itself resolved, so the carry below is not a
        // by-product of an early return.
        assert_eq!(payload.main_deck.len(), 1);
        assert_eq!(payload.printings, deck.printings);
    }

    /// The mixed annotation array: fifteen elements of which exactly three decode. Kept, in
    /// order: a valid `main_deck` annotation, one whose section this build does not
    /// know (`Unknown`), and a `commander` annotation with an extra key. Dropped:
    /// count -1, 1.5 and 4294967296; a numeric section; a missing `printing`; a
    /// string `printing`; and scalar, array and nested-map elements. Copied verbatim
    /// into the engine integration test `owner_printing_sidecar.rs` (test code
    /// cannot be shared across the crates).
    const MIXED_PRINTINGS: &str = r#"[
        {"section":"main_deck","name":"Forest","count":2,"printing":{"set_code":"lea","collector_number":"294"}},
        {"section":"main_deck","name":"Forest","count":-1,"printing":{"set_code":"lea","collector_number":"294"}},
        {"section":"main_deck","name":"Forest","count":1.5,"printing":{"set_code":"lea","collector_number":"294"}},
        {"section":"main_deck","name":"Forest","count":4294967296,"printing":{"set_code":"lea","collector_number":"294"}},
        {"section":7,"name":"Forest","count":1,"printing":{"set_code":"lea","collector_number":"294"}},
        {"section":"main_deck","name":"Forest","count":1},
        {"section":"main_deck","name":"Forest","count":1,"printing":"lea/294"},
        7,
        "text",
        null,
        true,
        [1,2,[3]],
        {"a":{"b":[{"c":1}]}},
        {"section":"sticker_sheets","name":"Sheet","count":1,"printing":{"set_code":"lea","collector_number":"294"}},
        {"section":"commander","name":"Forest","count":1,"printing":{"set_code":"lea","collector_number":"294"},"extra":{"k":[1]}}
    ]"#;

    fn mixed_printings_kept() -> Vec<DeckPrinting> {
        let lea = || CardPrinting::owner("lea", "294");
        vec![
            DeckPrinting {
                section: DeckSection::MainDeck,
                name: "Forest".to_string(),
                count: 2,
                printing: lea(),
            },
            DeckPrinting {
                section: DeckSection::Unknown,
                name: "Sheet".to_string(),
                count: 1,
                printing: lea(),
            },
            DeckPrinting {
                section: DeckSection::Commander,
                name: "Forest".to_string(),
                count: 1,
                printing: lea(),
            },
        ]
    }

    /// The sidecar decodes leniently inside the real adjacently tagged frames, in both
    /// key orders. With `data` first serde buffers the whole `data` object through its
    /// private `Content` before any field decoder runs, so this reaches
    /// `deserialize_deck_printings` through `ContentDeserializer`. Reverting the
    /// `deserialize_with` attribute fails every frame here (the malformed elements
    /// become a decode error).
    #[test]
    fn the_printings_sidecar_decodes_leniently_inside_adjacently_tagged_deck_frames() {
        use seat_reducer::types::DeckChoice;

        let data_first = r#"{"data":{"main_deck":["Forest"],"printings":MIXED,"sticker_sheets":["Sheet"]},"type":"DeckList"}"#
            .replace("MIXED", MIXED_PRINTINGS);
        let type_first = r#"{"type":"DeckList","data":{"main_deck":["Forest"],"printings":MIXED,"sticker_sheets":["Sheet"]}}"#
            .replace("MIXED", MIXED_PRINTINGS);
        for (order, frame) in [("data first", data_first), ("type first", type_first)] {
            let choice: DeckChoice = serde_json::from_str(&frame)
                .unwrap_or_else(|err| panic!("{order}: the frame must decode: {err}"));
            let DeckChoice::DeckList(deck) = choice else {
                panic!("{order}: expected a DeckList choice");
            };
            assert_eq!(deck.printings, mixed_printings_kept(), "{order}");
            // Reach guard: the field after `printings` decoded, so the stream
            // continued past the dropped elements.
            assert_eq!(deck.sticker_sheets, vec!["Sheet".to_string()], "{order}");
        }

        // A non-array value is an empty sidecar, not a frame error.
        let non_array = r#"{"data":{"main_deck":["Forest"],"printings":5,"sticker_sheets":["Sheet"]},"type":"DeckList"}"#;
        let DeckChoice::DeckList(deck) =
            serde_json::from_str::<DeckChoice>(non_array).expect("a non-array sidecar decodes")
        else {
            panic!("expected a DeckList choice");
        };
        assert!(deck.printings.is_empty());
        assert_eq!(deck.sticker_sheets, vec!["Sheet".to_string()]);

        // The native server's frame type: `deck` first, so `display_name` and the
        // required `public` are read after the buffered `deck` object.
        let create = r#"{"data":{"deck":{"main_deck":["Forest"],"printings":MIXED,"sticker_sheets":["Sheet"]},"display_name":"Host","public":false},"type":"CreateGameWithSettings"}"#
            .replace("MIXED", MIXED_PRINTINGS);
        let message: crate::protocol::ClientMessage =
            serde_json::from_str(&create).expect("the create frame decodes");
        let crate::protocol::ClientMessage::CreateGameWithSettings {
            deck, display_name, ..
        } = message
        else {
            panic!("expected CreateGameWithSettings");
        };
        assert_eq!(deck.printings, mixed_printings_kept());
        assert_eq!(display_name, "Host");
    }

    /// A well-formed element whose object key is serde_json's private raw-value
    /// token never fails the deck. This lives in server-core, not the engine test
    /// binary, on purpose: `lobby-broker` turns on `serde_json/raw_value`, and
    /// cargo unifies it into every server-core build, and the engine enables it
    /// too, so the row is placed beside the decoder it exercises. With
    /// `raw_value` on, `serde_json::Value`'s own `Deserialize` re-parses such an
    /// object as an embedded raw document and fails the deck; the decoder's own
    /// element materialiser never consults the token.
    #[test]
    fn a_raw_value_token_key_inside_an_element_never_fails_the_deck() {
        let frame = r#"{"main_deck":["Forest"],"printings":[
            {"$serde_json::private::RawValue":"not json"},
            {"section":"main_deck","name":"Forest","count":1,"printing":{"set_code":"lea","collector_number":"294"},"extra":{"$serde_json::private::RawValue":"not json"}}
        ],"sticker_sheets":["Sheet"]}"#;
        let deck: DeckData =
            serde_json::from_str(frame).expect("a token-keyed element must not fail the deck");
        assert_eq!(deck.printings, vec![forest_printing()]);
        assert_eq!(deck.sticker_sheets, vec!["Sheet".to_string()]);
    }

    fn card(name: &str) -> Value {
        json!({
            "name": name,
            "mana_cost": { "type": "Cost", "shards": [], "generic": 0 },
            "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
            "power": null,
            "toughness": null,
            "loyalty": null,
            "defense": null,
            "oracle_text": null,
            "non_ability_text": null,
            "flavor_name": null,
            "keywords": [],
            "abilities": [],
            "triggers": [],
            "static_abilities": [],
            "replacements": [],
            "color_override": null,
            "color_identity": [],
            "scryfall_oracle_id": format!("oracle-{name}"),
        })
    }

    fn db_from(names: &[&str]) -> CardDatabase {
        let entries: serde_json::Map<String, Value> = names
            .iter()
            .map(|name| (name.to_lowercase(), card(name)))
            .collect();
        CardDatabase::from_json_str(&Value::Object(entries).to_string()).unwrap()
    }

    /// One half of a split card: the shared `scryfall_oracle_id` and the
    /// `"layout": "split"` discriminant make `CardDatabase` fold the two faces
    /// into a single split card for off-stack characteristic queries.
    fn split_face(name: &str, oracle_id: &str, generic: u32) -> Value {
        json!({
            "name": name,
            "mana_cost": { "type": "Cost", "shards": [], "generic": generic },
            "card_type": { "supertypes": [], "core_types": ["Instant"], "subtypes": [] },
            "power": null,
            "toughness": null,
            "loyalty": null,
            "defense": null,
            "oracle_text": null,
            "non_ability_text": null,
            "flavor_name": null,
            "keywords": [],
            "abilities": [],
            "triggers": [],
            "static_abilities": [],
            "replacements": [],
            "color_override": null,
            "color_identity": [],
            "scryfall_oracle_id": oracle_id,
            "layout": "split",
        })
    }

    fn db_from_values(cards: &[(&str, Value)]) -> CardDatabase {
        let entries: serde_json::Map<String, Value> = cards
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect();
        CardDatabase::from_json_str(&Value::Object(entries).to_string()).unwrap()
    }

    /// CR 202.3d + CR 709.4b: a split card resolved through the SERVER transport
    /// resolver must carry the combined off-stack mana value, not just the
    /// submitted front face's. Regression for the fix that routes
    /// `resolve_entries` through `DeckEntry::from_resolved_face`: before it, the
    /// server cloned the face directly and server-side companion checks
    /// (Keruga / Lurrus / Obosh) saw only the front half's mana value.
    #[test]
    fn resolve_entries_stamps_split_card_off_stack_mana_value_override() {
        // Commit // Memory analog: front half MV 3, back half MV 4 → combined
        // off-stack MV 7. A deck holding only the "Commit" face must expose 7.
        let db = db_from_values(&[
            ("commit", split_face("Commit", "o-commit-memory", 3)),
            ("memory", split_face("Memory", "o-commit-memory", 4)),
        ]);

        let (entries, missing) = resolve_entries(&db, &["Commit".to_string()], "main");
        assert!(missing.is_empty(), "split face resolves: {missing:?}");
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];

        // The submitted face's own mana value is only 3 …
        assert_eq!(
            entry.card.mana_cost.mana_value(),
            3,
            "front face raw mana value"
        );
        // … but the server-resolved entry must expose the COMBINED off-stack MV.
        assert_eq!(
            entry.off_stack_mana_value(),
            7,
            "server-resolved split card must report the combined off-stack mana value \
             (CR 202.3d/709.4b), not the front face's — otherwise companion eligibility \
             is evaluated against the wrong value"
        );
    }

    #[test]
    fn resolve_entries_dedups_and_preserves_first_appearance_order() {
        // An empty database leaves every name unresolved, so the dedup and
        // ordering behavior is observable through `missing` without needing
        // real card data.
        let db = CardDatabase::default();
        let names = [
            "Bolt".to_string(),
            "Forest".to_string(),
            "Bolt".to_string(),
            "Island".to_string(),
        ];
        let (entries, missing) = resolve_entries(&db, &names, "main");

        assert!(entries.is_empty());
        // Deduplicated ("Bolt" appears once) and in first-appearance order —
        // not the randomized HashMap iteration order.
        let missing: Vec<&str> = missing.iter().map(String::as_str).collect();
        assert_eq!(missing, ["main:Bolt", "main:Forest", "main:Island"]);
    }

    #[test]
    fn resolve_deck_dedups_resolved_entries_in_first_appearance_order() {
        let db = db_from(&["Forest", "Lightning Bolt", "Shock"]);
        let payload = resolve_deck(
            &db,
            &ComboTable::default(),
            &deck(&["Forest", "Lightning Bolt", "Forest", "Shock"], &[], &[]),
        )
        .unwrap();

        let entries: Vec<_> = payload
            .main_deck
            .iter()
            .map(|entry| (entry.card.name.as_str(), entry.count))
            .collect();
        assert_eq!(
            entries,
            [("Forest", 2), ("Lightning Bolt", 1), ("Shock", 1)]
        );
    }

    #[test]
    fn resolve_deck_aggregates_missing_across_sections_in_sorted_order() {
        let db = CardDatabase::default();
        let err = resolve_deck(
            &db,
            &ComboTable::default(),
            &deck(&["Zed"], &["Alpha"], &["Mid"]),
        )
        .unwrap_err();

        let c = err.find("commander:Mid").expect("commander entry present");
        let m = err.find("main:Zed").expect("main entry present");
        let s = err
            .find("sideboard:Alpha")
            .expect("sideboard entry present");
        // Sorted alphabetically: commander: < main: < sideboard:
        assert!(c < m && m < s, "missing names not sorted: {err}");
    }

    #[test]
    fn resolve_deck_with_unresolved_name_errors() {
        let db = CardDatabase::default();
        assert!(resolve_deck(
            &db,
            &ComboTable::default(),
            &deck(&["Nonexistent Card"], &[], &[])
        )
        .is_err());
    }

    #[test]
    fn the_inverse_preserves_the_non_section_fields() {
        let db = db_from(&["Forest"]);
        let mut source = deck(&["Forest"], &[], &[]);
        source.sticker_sheets = vec!["Vampire Champion Fury".to_string()];
        source.bracket_tier = Some(engine::game::bracket_estimate::CommanderBracketTier::Cedh);
        source.printings = vec![forest_printing()];

        let payload = resolve_deck(&db, &ComboTable::default(), &source).expect("source resolves");
        let recovered = deck_data_from_payload(&db, &payload);
        let round_tripped =
            resolve_deck(&db, &ComboTable::default(), &recovered).expect("recovered list resolves");

        assert_eq!(round_tripped.sticker_sheets, source.sticker_sheets);
        assert_eq!(round_tripped.bracket_tier, source.bracket_tier);
        // The printings sidecar is carried unchanged through the inverse.
        assert_eq!(round_tripped.printings, source.printings);
        // Both are load-bearing downstream: this one gates `start_game`.
        assert!(engine::database::legality::validate_cedh_bracket(&[&round_tripped]).is_ok());
    }

    #[test]
    fn the_inverse_preserves_the_card_multiset_under_case_folding() {
        let db = db_from(&["Forest"]);
        let payload = resolve_deck(
            &db,
            &ComboTable::default(),
            &deck(&["Forest", "forest", "Forest"], &[], &[]),
        )
        .expect("case-folded duplicates resolve");
        // Reach guard: entries are keyed by the RAW submitted string, so the
        // two spellings really did stay apart on the way in — which is what
        // makes the coalescing below a measured property of the recovery.
        assert_eq!(payload.main_deck.len(), 2);
        assert_eq!(payload.main_deck[0].count, 2);
        assert_eq!(payload.main_deck[1].count, 1);

        let recovered = deck_data_from_payload(&db, &payload);
        assert_eq!(recovered.main_deck, vec!["Forest".to_string(); 3]);

        // A fixed point from the first pass on: the canonical names now
        // coalesce into a single entry that expands to the same multiset.
        let second_pass = resolve_deck(&db, &ComboTable::default(), &recovered).unwrap();
        assert_eq!(second_pass.main_deck.len(), 1);
        assert_eq!(
            deck_data_from_payload(&db, &second_pass).main_deck,
            recovered.main_deck
        );
    }

    #[test]
    fn the_inverse_emits_a_key_that_resolves_back_to_the_same_face() {
        // The shape `oracle_gen` mints for a homonym collision: the winner
        // holds the bare key, the loser only `<lowercased name> [<oracle id>]`.
        const WINNER: &str = "4457ed35-7c10-48c8-9776-456485fdf070";
        const LOSER: &str = "5963eef1-1022-42b1-8a0c-fc9850bfc2a3";
        let mut winner = card("Lightning Bolt");
        winner["scryfall_oracle_id"] = json!(WINNER);
        let mut loser = card("Lightning Bolt");
        loser["scryfall_oracle_id"] = json!(LOSER);
        let alias_key = format!("lightning bolt [{LOSER}]");
        let db = db_from_values(&[("lightning bolt", winner), (alias_key.as_str(), loser)]);

        let payload = resolve_deck(&db, &ComboTable::default(), &deck(&[&alias_key], &[], &[]))
            .expect("alias resolves");
        // Reach guard: the fixture really produced the loser face, whose bare
        // name belongs to the winner.
        assert_eq!(payload.main_deck[0].card.name, "Lightning Bolt");
        assert_eq!(
            payload.main_deck[0].card.scryfall_oracle_id.as_deref(),
            Some(LOSER)
        );

        let recovered = deck_data_from_payload(&db, &payload);
        let round_tripped =
            resolve_deck(&db, &ComboTable::default(), &recovered).expect("recovered list resolves");

        assert_eq!(
            round_tripped.main_deck[0]
                .card
                .scryfall_oracle_id
                .as_deref(),
            Some(LOSER),
            "the recovered list must name this face, not the homonym that won"
        );
        // Control: the bare name — what a payload-only inverse emits — resolves
        // to a different card entirely.
        let bare = resolve_deck(
            &db,
            &ComboTable::default(),
            &deck(&["Lightning Bolt"], &[], &[]),
        )
        .unwrap();
        assert_eq!(
            bare.main_deck[0].card.scryfall_oracle_id.as_deref(),
            Some(WINNER)
        );
    }

    #[test]
    fn round_trip_name_uses_the_oracle_id_key_when_nothing_holds_the_bare_name() {
        // `oracle_gen` files a face that cannot claim the short name under
        // `<lowercased name> [<oracle id>]`. When no entry holds the bare name
        // at all, that key is the only way back to this face.
        let oracle_id = "oracle-Shifty Face";
        let storage_key = format!("shifty face [{oracle_id}]");
        let entries: serde_json::Map<String, Value> = [(storage_key.clone(), card("Shifty Face"))]
            .into_iter()
            .collect();
        let db = CardDatabase::from_json_str(&Value::Object(entries).to_string())
            .expect("fixture database parses");

        let face = db
            .get_face_by_name(&storage_key)
            .expect("the oracle-id key resolves");
        // Reach guard: the branch under test is only entered when the bare-name
        // lookup misses, so a fixture that still answered it would pass
        // vacuously.
        assert!(
            db.get_face_by_name("Shifty Face").is_none(),
            "fixture precondition: no entry holds the bare name"
        );

        let emitted = round_trip_name(&db, face);
        assert_eq!(emitted, storage_key);
        assert!(
            db.get_face_by_name(&emitted).is_some(),
            "the emitted name must resolve back to a face, or the seat loses its deck on restore"
        );
        let mut source = deck(&[storage_key.as_str(); 8], &[], &[]);
        source.printings = vec![selected(
            DeckSection::MainDeck,
            &storage_key,
            3,
            "qualified",
        )];
        let payload = resolve_deck(&db, &ComboTable::default(), &source).unwrap();
        assert_eq!(payload.printings, source.printings);
        let inverse = deck_data_from_payload(&db, &payload);
        let restored = resolve_deck(&db, &ComboTable::default(), &inverse).unwrap();
        assert_eq!(restored.printings, source.printings);
        for resolved in [&payload, &restored] {
            let state = loaded(
                &db,
                resolved,
                engine::types::format::FormatConfig::freeform(),
                0,
            );
            let objects: Vec<_> = state.objects.values().filter(|o| o.owner.0 == 0).collect();
            assert_eq!(objects.len(), 8);
            assert_eq!(
                objects
                    .iter()
                    .filter(
                        |o| o.printing.get().as_deref() == Some(&source.printings[0].printing)
                            && o.base_printing.get() == o.printing.get()
                    )
                    .count(),
                3
            );
        }
    }

    #[test]
    fn round_trip_name_keeps_the_bare_name_when_it_leads_back() {
        // Control for the case above: the common face still round-trips under
        // its short name, so the oracle-id form stays confined to the miss.
        let db = db_from(&["Forest"]);
        let face = db.get_face_by_name("Forest").expect("bare name resolves");
        assert_eq!(round_trip_name(&db, face), "Forest");
    }

    fn selected(section: DeckSection, name: &str, count: u32, set: &str) -> DeckPrinting {
        DeckPrinting {
            section,
            name: name.into(),
            count,
            printing: CardPrinting::owner(set, "1"),
        }
    }

    fn loaded(
        db: &CardDatabase,
        seat: &PlayerDeckPayload,
        format: engine::types::format::FormatConfig,
        mode: usize,
    ) -> engine::types::game_state::GameState {
        use engine::game::deck_loading::{
            load_and_hydrate_decks, load_deck_into_state, DeckPayload,
        };
        use engine::types::{
            game_state::{ActionDisposition, GameState, WaitingFor},
            player::PlayerId,
        };
        let payload = DeckPayload {
            player: seat.clone(),
            opponent: seat.clone(),
            ..Default::default()
        };
        let mut state = GameState::new(format, 2, 4910);
        assert!(state.card_db.is_none());
        match mode {
            0 => load_and_hydrate_decks(&mut state, &payload, Some(db)),
            1 => load_and_hydrate_decks(&mut state, &payload, None),
            2 => load_deck_into_state(&mut state, &payload),
            _ => unreachable!(),
        }
        if mode != 0 {
            assert!(state.card_db.is_none());
        }
        let result = engine::game::engine::start_game_with_starting_player(&mut state, PlayerId(0));
        assert!(matches!(result.disposition, ActionDisposition::Applied));
        assert!(matches!(
            result.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
        assert_eq!(
            state
                .players
                .iter()
                .map(|p| p.hand.len())
                .collect::<Vec<_>>(),
            [7, 7]
        );
        state
    }

    #[test]
    fn commander_draft_aliases_bind_dense_printings_at_placement() {
        use engine::types::format::FormatConfig;

        const ROGRAKH: &str = "Rograkh, Son of Rohgahh";
        const ALIAS: &str = "ROGRAKH, SON OF ROHGAHH";
        let db = CardDatabase::from_json_str(r#"{
  "rograkh, son of rohgahh": {
    "name": "Rograkh, Son of Rohgahh",
    "mana_cost": {
      "type": "Cost",
      "shards": [],
      "generic": 0
    },
    "card_type": {
      "supertypes": [
        "Legendary"
      ],
      "core_types": [
        "Creature"
      ],
      "subtypes": [
        "Kobold",
        "Warrior"
      ]
    },
    "power": {
      "type": "Fixed",
      "value": 0
    },
    "toughness": {
      "type": "Fixed",
      "value": 1
    },
    "loyalty": null,
    "defense": null,
    "oracle_text": "First strike, menace, trample\nPartner (You can have two commanders if both have partner.)",
    "non_ability_text": null,
    "flavor_name": null,
    "keywords": [
      "FirstStrike",
      "Menace",
      {
        "Partner": {
          "type": "Generic"
        }
      },
      "Trample"
    ],
    "abilities": [],
    "triggers": [],
    "static_abilities": [],
    "replacements": [],
    "color_override": [
      "Red"
    ],
    "color_identity": [
      "Red"
    ],
    "scryfall_oracle_id": "584cee10-f18c-4633-95cc-f2e7a11841ac",
    "brawl_commander": true,
    "is_commander": true,
    "metadata": {
      "source_printing_ids": [
        "465d0ef9-3dbc-4b80-a061-54db2f3ecefc",
        "a4fab67f-00c2-4125-9262-d21a29411797",
        "bb16341a-f793-4b0e-b4ef-3fc56aae3807",
        "c7e7c27a-47e4-47d1-90b3-88a936839cbc"
      ]
    },
    "legalities": {
      "commander": "legal",
      "duel": "restricted",
      "legacy": "legal",
      "oathbreaker": "legal",
      "vintage": "legal"
    },
    "printings": [
      "CMR",
      "PF25",
      "PLST",
      "PRM",
      "SLD"
    ],
    "rulings": [
      {
        "date": "2020-11-10",
        "text": "An effect that checks whether you control your commander is satisfied if you control one or both of your two commanders."
      },
      {
        "date": "2020-11-10",
        "text": "Both commanders start in the command zone, and the remaining 98 cards (or 58 cards in a Commander Draft game) of your deck are shuffled to become your library."
      },
      {
        "date": "2020-11-10",
        "text": "If something refers to your commander while you have two commanders, it refers to one of them of your choice. If you are instructed to perform an action on your commander (e.g. put it from the command zone into your hand due to Command Beacon), you choose one of your commanders at the time the effect happens."
      },
      {
        "date": "2020-11-10",
        "text": "If your Commander deck has two commanders, you can only include cards whose own color identities are also found in your commanders' combined color identities. If Falthis and Kediss are your commanders, your deck may contain cards with black and/or red in their color identity, but not cards with green, white, or blue."
      },
      {
        "date": "2020-11-10",
        "text": "Once the game begins, your two commanders are tracked separately. If you cast one, you won't have to pay an additional {2} the first time you cast the other. A player loses the game after having been dealt 21 damage from any one of them, not from both of them combined."
      },
      {
        "date": "2020-11-10",
        "text": "To have two commanders, both must have the partner ability as the game begins. Losing the ability during the game doesn't cause either to cease to be your commander."
      },
      {
        "date": "2020-11-10",
        "text": "You can choose two commanders with partner that are the same color or colors. In Commander Draft, you can even choose two of the same commander with partner if you drafted them. If you do this, make sure you keep the number of times you've cast each from the command zone clear for \"commander tax\" purposes."
      }
    ],
    "rarities": [
      "uncommon",
      "rare"
    ]
  },
  "mountain": {
    "name": "Mountain",
    "mana_cost": {
      "type": "NoCost"
    },
    "card_type": {
      "supertypes": [
        "Basic"
      ],
      "core_types": [
        "Land"
      ],
      "subtypes": [
        "Mountain"
      ]
    },
    "power": null,
    "toughness": null,
    "loyalty": null,
    "defense": null,
    "oracle_text": "({T}: Add {R}.)",
    "non_ability_text": null,
    "flavor_name": null,
    "keywords": [],
    "abilities": [
      {
        "kind": "Activated",
        "effect": {
          "type": "Mana",
          "produced": {
            "type": "Fixed",
            "colors": [
              "Red"
            ]
          }
        },
        "cost": {
          "type": "Tap"
        },
        "sub_ability": null,
        "duration": null,
        "description": null,
        "target_prompt": null,
        "condition": null,
        "optional_targeting": false,
        "optional": false,
        "forward_result": false,
        "is_mana_ability": true
      }
    ],
    "triggers": [],
    "static_abilities": [],
    "replacements": [],
    "color_override": null,
    "color_identity": [
      "Red"
    ],
    "scryfall_oracle_id": "a3fb7228-e76b-4e96-a40e-20b5fed75685",
    "legalities": {
      "brawl": "legal",
      "commander": "legal",
      "duel": "legal",
      "historic": "legal",
      "legacy": "legal",
      "modern": "legal",
      "oathbreaker": "legal",
      "pauper": "legal",
      "paupercommander": "legal",
      "pioneer": "legal",
      "premodern": "legal",
      "standard": "legal",
      "standardbrawl": "legal",
      "timeless": "legal",
      "vintage": "legal"
    },
    "rarities": [
      "common",
      "rare"
    ]
  }
}"#)
            .expect("real Rograkh and Mountain records parse");
        for name in [ALIAS, ROGRAKH] {
            let face = db.get_face_by_name(name).expect("both spellings resolve");
            assert_eq!(face.name, ROGRAKH);
            assert_eq!(round_trip_name(&db, face), ROGRAKH);
        }

        let mut etched = CardPrinting::owner("cmr", "575");
        etched.finish = Some(json!("etched"));
        let canonical = CardPrinting::owner("cmr", "197");
        let dense = [&canonical, &etched];
        for expected in [&dense[..], &[]] {
            let mut source = deck(&["Mountain"; 58], &[], &[ALIAS, ROGRAKH]);
            source.printings = expected
                .iter()
                .map(|printing| DeckPrinting {
                    section: DeckSection::Commander,
                    name: ROGRAKH.into(),
                    count: 1,
                    printing: (*printing).clone(),
                })
                .collect();
            let seat = resolve_deck(&db, &ComboTable::default(), &source).expect("native resolves");
            assert_eq!(
                seat.commander
                    .iter()
                    .map(|entry| entry.count)
                    .collect::<Vec<_>>(),
                [1, 1]
            );
            let mut game =
                engine::types::game_state::GameState::new(FormatConfig::commander_draft(), 3, 4910);
            let payload = engine::game::deck_loading::DeckPayload {
                player: seat.clone(),
                opponent: seat.clone(),
                ai_decks: vec![seat],
                ..Default::default()
            };
            engine::game::deck_loading::load_and_hydrate_decks(&mut game, &payload, Some(&db));
            let objects: Vec<_> = game
                .command_zone
                .iter()
                .filter_map(|id| game.objects.get(id))
                .filter(|object| object.owner.0 == 0 && object.is_commander)
                .collect();
            assert_eq!(objects.len(), 2);
            for (index, object) in objects.iter().enumerate() {
                assert_eq!(object.name, ROGRAKH);
                assert_eq!(
                    object.printing.get().as_deref(),
                    expected.get(index).copied()
                );
                assert_eq!(
                    object.base_printing.get().as_deref(),
                    expected.get(index).copied()
                );
            }
        }
    }

    #[test]
    fn homonym_printings_survive_inverse_and_database_free_loading() {
        use engine::types::format::FormatConfig;
        let mut winner = card("Twin");
        winner["scryfall_oracle_id"] = json!("winner");
        let mut loser = card("Twin");
        loser["scryfall_oracle_id"] = json!("loser");
        let db = db_from_values(&[("twin", winner), ("twin [loser]", loser)]);
        for choice in ["Twin", "twin [loser]"] {
            for format in [FormatConfig::freeform(), FormatConfig::commander()] {
                let command = format.command_zone_holds_decklist_commander();
                let mut source = deck(
                    &[
                        "Twin",
                        "twin [loser]",
                        "twin [loser]",
                        "twin [loser]",
                        "TWIN",
                        "TWIN",
                        "TWIN",
                        "TWIN",
                    ],
                    &[],
                    if command { &["Twin"] } else { &[] },
                );
                source.printings =
                    vec![selected(DeckSection::MainDeck, choice, u32::MAX, "chosen")];
                let resolved = resolve_deck(&db, &ComboTable::default(), &source).unwrap();
                assert_eq!(
                    resolved
                        .main_deck
                        .iter()
                        .map(|e| e.count)
                        .collect::<Vec<_>>(),
                    [1, 3, 4]
                );
                assert_eq!(
                    resolved.printings,
                    [selected(
                        DeckSection::MainDeck,
                        choice,
                        if choice == "Twin" { 5 } else { 3 },
                        "chosen"
                    )]
                );
                let inverse = resolve_deck(
                    &db,
                    &ComboTable::default(),
                    &deck_data_from_payload(&db, &resolved),
                )
                .unwrap();
                assert_eq!(inverse.printings, resolved.printings);
                let decoded: PlayerDeckPayload =
                    serde_json::from_str(&serde_json::to_string(&resolved).unwrap()).unwrap();
                for payload in [&resolved, &inverse, &decoded] {
                    for mode in 0..3 {
                        let state = loaded(&db, payload, format.clone(), mode);
                        for owner in [0, 1] {
                            for (oracle, count) in [("winner", 5), ("loser", 3)] {
                                let objects: Vec<_> = state
                                    .objects
                                    .values()
                                    .filter(|o| {
                                        o.owner.0 == owner
                                            && o.printed_ref.as_ref().unwrap().oracle_id == oracle
                                    })
                                    .collect();
                                assert_eq!(objects.len(), count);
                                let selected_oracle =
                                    if choice == "Twin" { "winner" } else { "loser" };
                                let expected = if oracle == selected_oracle {
                                    count - usize::from(command && oracle == "winner")
                                } else {
                                    0
                                };
                                assert_eq!(
                                    objects
                                        .iter()
                                        .filter(|o| o.printing.get().is_some())
                                        .count(),
                                    expected
                                );
                                for object in objects {
                                    assert_eq!(object.printing.get(), object.base_printing.get());
                                    if let Some(printing) = object.printing.get() {
                                        assert_eq!(
                                            printing.as_ref(),
                                            &source.printings[0].printing
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn simultaneous_homonym_printings_keep_independent_budgets_and_objects() {
        let mut winner = card("Twin");
        winner["scryfall_oracle_id"] = json!("winner");
        let mut loser = card("Twin");
        loser["scryfall_oracle_id"] = json!("loser");
        let db = db_from_values(&[("twin", winner), ("twin [loser]", loser)]);
        let mut source = deck(
            &[
                "Twin",
                "twin [loser]",
                "TWIN",
                "twin [loser]",
                "TWIN",
                "twin [loser]",
                "TWIN",
                "TWIN",
            ],
            &[],
            &[],
        );
        source.printings = vec![
            selected(DeckSection::MainDeck, "Twin", u32::MAX, "winner-art"),
            selected(DeckSection::MainDeck, "twin [loser]", u32::MAX, "loser-art"),
        ];
        let expected = [
            selected(DeckSection::MainDeck, "Twin", 5, "winner-art"),
            selected(DeckSection::MainDeck, "twin [loser]", 3, "loser-art"),
        ];
        let resolved = resolve_deck(&db, &ComboTable::default(), &source).unwrap();
        assert_eq!(resolved.printings, expected);
        let inverse = deck_data_from_payload(&db, &resolved);
        assert_eq!(inverse.printings, expected);
        let restored = resolve_deck(&db, &ComboTable::default(), &inverse).unwrap();
        assert_eq!(restored.printings, expected);
        for payload in [&resolved, &restored] {
            for mode in 0..3 {
                let state = loaded(
                    &db,
                    payload,
                    engine::types::format::FormatConfig::freeform(),
                    mode,
                );
                assert_eq!(state.objects.len(), 16);
                for owner in [0, 1] {
                    for (oracle, count, printing) in [
                        ("winner", 5, &expected[0].printing),
                        ("loser", 3, &expected[1].printing),
                    ] {
                        let objects: Vec<_> = state
                            .objects
                            .values()
                            .filter(|object| {
                                object.owner.0 == owner
                                    && object.printed_ref.as_ref().unwrap().oracle_id == oracle
                            })
                            .collect();
                        assert_eq!(objects.len(), count);
                        for object in objects {
                            assert_eq!(object.name, "Twin");
                            assert_eq!(object.printing.get().as_deref(), Some(printing));
                            assert_eq!(object.base_printing.get().as_deref(), Some(printing));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn server_normalizes_duplicate_alias_budgets_and_invalid_rows() {
        let db = db_from(&["Forest", "Island"]);
        let mut source = deck(
            &[
                "Forest", "Island", "forest", "Forest", "Island", "forest", "Forest", "Island",
            ],
            &["Forest"],
            &[],
        );
        source.printings = vec![
            selected(DeckSection::Unknown, "Forest", 1, "invalid"),
            selected(DeckSection::MainDeck, "Forest", 0, "zero"),
            selected(DeckSection::MainDeck, "Missing", 9, "missing"),
            selected(DeckSection::Commander, "Forest", 9, "wrong-section"),
            selected(DeckSection::MainDeck, "FOREST", 2, "first"),
            selected(DeckSection::Sideboard, "Forest", 9, "side"),
            selected(DeckSection::MainDeck, "forest", u32::MAX, "second"),
        ];
        for invalid in ["", "bad\u{0085}value"] {
            for field in 0..3 {
                let mut row = selected(DeckSection::MainDeck, "Forest", 1, "invalid");
                match field {
                    0 => row.name = invalid.into(),
                    1 => row.printing.set_code = invalid.into(),
                    2 => row.printing.collector_number = invalid.into(),
                    _ => unreachable!(),
                }
                source.printings.insert(0, row);
            }
        }
        let resolved = resolve_deck(&db, &ComboTable::default(), &source).unwrap();
        assert_eq!(
            resolved.printings,
            [
                selected(DeckSection::MainDeck, "Forest", 2, "first"),
                selected(DeckSection::Sideboard, "Forest", 1, "side"),
                selected(DeckSection::MainDeck, "Forest", 3, "second"),
            ]
        );
        let state = loaded(
            &db,
            &resolved,
            engine::types::format::FormatConfig::freeform(),
            0,
        );
        for owner in [0, 1] {
            let mut prints: Vec<_> = state
                .objects
                .values()
                .filter(|o| o.owner.0 == owner)
                .filter_map(|o| {
                    assert_eq!(o.printing.get(), o.base_printing.get());
                    o.printing.get().as_ref().map(|p| p.set_code.as_str())
                })
                .collect();
            prints.sort();
            assert_eq!(prints, ["first", "first", "second", "second", "second"]);
        }
        source.main_deck.push("Missing".into());
        assert!(resolve_deck(&db, &ComboTable::default(), &source).is_err());
    }

    #[test]
    fn resolve_deck_empty_deck_is_ok() {
        let db = CardDatabase::default();
        let payload = resolve_deck(&db, &ComboTable::default(), &deck(&[], &[], &[])).unwrap();
        assert!(payload.main_deck.is_empty());
        assert!(payload.sideboard.is_empty());
        assert!(payload.commander.is_empty());
    }

    #[test]
    fn resolve_deck_carries_the_combo_floor_into_the_estimated_tier() {
        let db = db_from(&["Test Commander", "Combo Alpha", "Combo Beta"]);
        let combo_piece = |name: &str| ComboPiece {
            key: name.to_lowercase(),
            display: name.to_string(),
            zone: ComboPieceZone::Anywhere,
        };
        let combos = ComboTable::from_doc(ComboTableDoc {
            provenance: ComboProvenance {
                snapshot_date: "2026-09-27".to_string(),
                table_version: "test-v1".to_string(),
                attribution: "test fixture".to_string(),
                card_pool_version: "test-pool".to_string(),
                filtered: ComboFilterCounts::default(),
                omitted: vec![
                    ComboOmission::PrerequisiteText,
                    ComboOmission::ResultText,
                    ComboOmission::UnmodeledResultClasses,
                ],
            },
            entries: vec![ComboEntry {
                pieces: [combo_piece("Combo Alpha"), combo_piece("Combo Beta")],
                relevance: ComboRelevance::Standalone,
                setup: ComboSetup::AsPrinted,
                mana_value_needed: 0,
                assemble_cost: 7,
                popularity: 1,
                outcomes: BTreeSet::from([ComboOutcome::Unbounded(ComboResource::Mana)]),
                axes: BTreeSet::new(),
            }],
        });
        let deck = deck(&["Combo Alpha", "Combo Beta"], &[], &["Test Commander"]);

        let measured = resolve_deck(&db, &combos, &deck).expect("measured deck resolves");
        assert_eq!(
            measured.estimated_bracket_tier,
            Some(CommanderBracketTier::Upgraded)
        );

        let unmeasured =
            resolve_deck(&db, &ComboTable::default(), &deck).expect("unmeasured deck resolves");
        assert_eq!(
            unmeasured.estimated_bracket_tier,
            Some(CommanderBracketTier::Core)
        );
    }
}
