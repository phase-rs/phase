//! The pick log of a local solo draft: what each booster offered the human and
//! what they took, recorded as the picks are made and read back once the draft
//! is over.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::types::{DraftCardInstance, DraftError, DraftPickRecord, DraftSession, DraftStatus};

/// Engine-authoritative selection status of one offered copy in a pick log entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickLogCardSelection {
    Picked,
    Passed,
}

/// One card offered in a recorded pick step, paired with whether the seat took it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPickLogCard {
    pub card: DraftCardInstance,
    pub selection: PickLogCardSelection,
}

/// One recorded pick step, with its offered cards and selection classifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPickLogEntry {
    /// Zero-based draft round.
    pub pack_number: u8,
    /// Zero-based pick step within the round.
    pub pick_number: u64,
    /// The booster as the seat saw it, in pack order, each copy classified.
    pub offered: Vec<DraftPickLogCard>,
}

/// Record `picked` as `seat`'s answer to the booster in front of it. Called
/// with a validated selection, before any card leaves that booster.
///
/// Only an explicitly local solo draft keeps a log: a hosted pod started with
/// one human and bot fill still uploads snapshots across the P2P backup trust
/// boundary and must never record private pick history.
pub(crate) fn record_pick(session: &mut DraftSession, seat: u8, picked: &[String]) {
    if session.local_solo_seat() != Some(seat) {
        return;
    }
    let Some(offered) = session.head_pack(seat) else {
        return;
    };
    let offered_card_instance_ids = offered
        .0
        .iter()
        .map(|card| card.instance_id.clone())
        .collect();
    // A FIFO seat counts its own steps; a barrier pod steps together.
    let pick_number = session
        .fifo
        .as_ref()
        .and_then(|fifo| fifo.seats.get(usize::from(seat)))
        .map_or(u64::from(session.pick_number), |progress| {
            progress.round_completed_steps
        });
    session.pick_log.push(DraftPickRecord {
        pack_number: session.current_pack_number,
        pick_number,
        offered_card_instance_ids,
        picked_card_instance_ids: picked.to_vec(),
    });
}

/// The local solo human's pick steps, in order.
///
/// CR 905.1c: "During the draft, a player can look only at cards in the booster
/// pack they are currently drafting from, cards they have already drafted", and
/// revealed or face-up cards. A log of earlier boosters is therefore refused
/// until the draft is over.
pub fn pick_log(session: &DraftSession) -> Result<Vec<DraftPickLogEntry>, DraftError> {
    match session.status {
        DraftStatus::Lobby | DraftStatus::Drafting | DraftStatus::Review | DraftStatus::Paused => {
            return Err(DraftError::InvalidTransition {
                from: session.status,
                action: "PickLog".to_string(),
            })
        }
        DraftStatus::Deckbuilding
        | DraftStatus::Pairing
        | DraftStatus::MatchInProgress
        | DraftStatus::RoundComplete
        | DraftStatus::Complete
        | DraftStatus::Abandoned => {}
    }
    // A FIFO session's catalog holds every dealt card; a barrier draft burns
    // none, so once it is over every card rests in a pool.
    let catalog = session
        .fifo
        .iter()
        .flat_map(|fifo| fifo.cards.values().map(|dealt| &dealt.card));
    let cards: HashMap<&str, &DraftCardInstance> = session
        .pools
        .iter()
        .flatten()
        .chain(catalog)
        .map(|card| (card.instance_id.as_str(), card))
        .collect();
    Ok(session
        .pick_log
        .iter()
        .map(|record| {
            let picked_ids: HashSet<&str> = record
                .picked_card_instance_ids
                .iter()
                .map(String::as_str)
                .collect();
            DraftPickLogEntry {
                pack_number: record.pack_number,
                pick_number: record.pick_number,
                offered: record
                    .offered_card_instance_ids
                    .iter()
                    .filter_map(|id| {
                        cards.get(id.as_str()).map(|&card| DraftPickLogCard {
                            card: card.clone(),
                            selection: if picked_ids.contains(card.instance_id.as_str()) {
                                PickLogCardSelection::Picked
                            } else {
                                PickLogCardSelection::Passed
                            },
                        })
                    })
                    .collect(),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cube::{cube_cards_from_entries, parse_cube_list, CubePackSource};
    use crate::pack_source::FixturePackSource;
    use crate::pick_pass::legal_auto_selection;
    use crate::session::apply_at;
    use crate::types::*;
    use engine::database::CardDatabase;
    use engine::types::card::{CardFace, DraftEffect};
    use engine::types::card_type::{CardType, CoreType};
    use engine::types::mana::{ManaCost, ManaCostShard};
    use engine::types::player::PlayerId;
    use engine::types::PtValue;

    const CARDS_PER_PACK: u8 = 3;

    /// A two-seat, two-pack draft whose first `humans` seats are people.
    fn started_kind(kind: DraftKind, flow: DraftFlow, humans: u8, pod_size: u8) -> DraftSession {
        let cards_per_pack = if kind == DraftKind::CommanderDraft {
            4
        } else {
            CARDS_PER_PACK
        };
        let config = DraftConfig {
            flow,
            selection_policy: DraftSelectionPolicy::default(),
            clock_policy: DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind,
            pod_size,
            cards_per_pack,
            pack_count: 2,
            min_deck_size: kind.procedure().min_deck_size,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats = (0..pod_size)
            .map(|seat| match seat < humans {
                true => DraftSeat::Human {
                    player_id: PlayerId(seat),
                    display_name: format!("Player {seat}"),
                },
                false => DraftSeat::Bot {
                    name: format!("Bot {seat}"),
                },
            })
            .collect();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack,
        };
        let code = "TEST-LOG".to_string();
        let mut session = match flow {
            DraftFlow::LegacyBarrier => DraftSession::new(config, seats, code),
            DraftFlow::FifoAsync => {
                DraftSession::new_fifo(config, seats, code, DraftSessionId("log".to_string()))
                    .unwrap()
            }
        };
        apply_at(&mut session, DraftAction::StartDraft, Some(&source), 1).unwrap();
        session
    }

    fn started(flow: DraftFlow, humans: u8) -> DraftSession {
        started_kind(DraftKind::Quick, flow, humans, 2)
    }

    fn ids(pack: &DraftPack) -> Vec<String> {
        pack.0.iter().map(|card| card.instance_id.clone()).collect()
    }

    /// Draft every pick, the last card(s) of each booster, returning what seat 0
    /// saw and took.
    fn draft_out(session: &mut DraftSession) -> Vec<(Vec<String>, Vec<String>)> {
        let mut seen = Vec::new();
        let pod_size = session.seats.len() as u8;
        let pick_count = usize::from(session.kind.procedure().cards_per_pick);
        while session.status == DraftStatus::Drafting {
            for seat in 0..pod_size {
                if session.config.flow == DraftFlow::LegacyBarrier
                    && session.seats_picked_this_round.get(seat)
                {
                    continue;
                }
                let Some(offered) = session.head_pack(seat).map(ids) else {
                    continue;
                };
                let take = pick_count.min(offered.len());
                if take == 0 {
                    continue;
                }
                let taken: Vec<String> = offered[offered.len() - take..].to_vec();
                let action = match session.config.flow {
                    DraftFlow::LegacyBarrier => DraftAction::Pick {
                        seat,
                        card_instance_ids: taken.clone(),
                    },
                    DraftFlow::FifoAsync => {
                        let Some(DraftAction::Select {
                            seat,
                            prompt_id,
                            burned_card_instance_ids,
                            effect_card_instance_ids,
                            ..
                        }) = legal_auto_selection(session, seat)
                        else {
                            continue;
                        };
                        DraftAction::Select {
                            seat,
                            prompt_id,
                            picked_card_instance_ids: taken.clone(),
                            burned_card_instance_ids,
                            effect_card_instance_ids,
                        }
                    }
                };
                apply_at(session, action, None, 1).unwrap();
                if seat == 0 {
                    seen.push((offered, taken));
                }
            }
        }
        seen
    }

    #[test]
    fn a_solo_draft_logs_every_booster_its_human_saw_on_both_flows() {
        for flow in [DraftFlow::LegacyBarrier, DraftFlow::FifoAsync] {
            let mut session = started(flow, 1);
            let seen = draft_out(&mut session);
            assert_eq!(seen.len(), 6);

            // The log survives the save a resumed draft is read from.
            let saved = serde_json::to_string(&session).unwrap();
            let restored: DraftSession = serde_json::from_str(&saved).unwrap();
            restored.validate_persisted_snapshot().unwrap();
            let log = pick_log(&restored).unwrap();

            let logged: Vec<_> = log
                .iter()
                .map(|entry| {
                    let offered = entry
                        .offered
                        .iter()
                        .map(|item| item.card.instance_id.clone())
                        .collect();
                    let picked: Vec<String> = entry
                        .offered
                        .iter()
                        .filter(|item| item.selection == PickLogCardSelection::Picked)
                        .map(|item| item.card.instance_id.clone())
                        .collect();
                    assert_eq!(picked.len(), 1);
                    (offered, picked)
                })
                .collect();
            assert_eq!(logged, seen, "{flow:?}");
            let steps: Vec<_> = log
                .iter()
                .map(|entry| (entry.pack_number, entry.pick_number))
                .collect();
            assert_eq!(steps, [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)]);
        }
    }

    /// CR 905.1c: a player may not look back at a booster they passed while the
    /// draft goes on.
    #[test]
    fn the_log_is_refused_until_the_draft_is_over() {
        let mut session = started(DraftFlow::FifoAsync, 1);
        let action = legal_auto_selection(&session, 0).unwrap();
        apply_at(&mut session, action, None, 1).unwrap();
        assert_eq!(session.pick_log.len(), 1);
        assert!(matches!(
            pick_log(&session),
            Err(DraftError::InvalidTransition {
                from: DraftStatus::Drafting,
                ..
            })
        ));
    }

    #[test]
    fn a_pod_of_two_humans_keeps_no_log_and_its_snapshot_shape() {
        let mut session = started(DraftFlow::LegacyBarrier, 2);
        draft_out(&mut session);
        assert!(session.pick_log.is_empty());
        let snapshot = serde_json::to_value(&session).unwrap();
        assert!(snapshot.get("pick_log").is_none());
    }

    /// A hosted pod started with one human and bot fill is NOT a local solo
    /// draft and must never record or serialize `pick_log`.
    #[test]
    fn hosted_pods_with_one_human_and_bot_fill_never_record_a_pick_log() {
        for (kind, pod_size) in [
            (DraftKind::Premier, 2),
            (DraftKind::Traditional, 2),
            (DraftKind::CommanderDraft, 3),
        ] {
            let mut session = started_kind(kind, DraftFlow::LegacyBarrier, 1, pod_size);
            draft_out(&mut session);
            assert!(
                session.pick_log.is_empty(),
                "{kind:?} with 1 human + bots must not record pick_log"
            );
            let snapshot = serde_json::to_value(&session).unwrap();
            assert!(
                snapshot.get("pick_log").is_none(),
                "{kind:?} snapshot must omit pick_log"
            );
        }
    }

    /// CR 905.2: deal and draft printed Cogwork Librarian through the local
    /// Cube path, then spend its effect on a later booster containing duplicate
    /// copies. Both selected copies are logged against the original booster
    /// before Librarian returns to it, and the projection classifies each copy
    /// individually (including duplicate names).
    #[test]
    fn a_draft_effect_pick_logs_both_cards_and_classifies_duplicate_names() {
        let mut export = serde_json::Map::new();
        export.insert(
            "cogwork librarian".to_string(),
            serde_json::to_value(CardFace {
                name: "Cogwork Librarian".to_string(),
                mana_cost: ManaCost::Cost {
                    shards: vec![],
                    generic: 4,
                },
                card_type: CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Artifact, CoreType::Creature],
                    subtypes: vec!["Construct".to_string()],
                },
                power: Some(PtValue::Fixed(3)),
                toughness: Some(PtValue::Fixed(3)),
                oracle_text: Some(
                    "Draft this card face up.\nAs you draft a card, you may draft an additional card from that booster pack. If you do, put this card into that booster pack."
                        .to_string(),
                ),
                scryfall_oracle_id: Some("ec0d964e-ca2c-4252-8551-cf1916576653".to_string()),
                ..CardFace::default()
            })
            .unwrap(),
        );
        export.insert(
            "grizzly bears".to_string(),
            serde_json::to_value(CardFace {
                name: "Grizzly Bears".to_string(),
                mana_cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Green],
                    generic: 1,
                },
                card_type: CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Creature],
                    subtypes: vec!["Bear".to_string()],
                },
                power: Some(PtValue::Fixed(2)),
                toughness: Some(PtValue::Fixed(2)),
                scryfall_oracle_id: Some("14c8f55d-d177-4c25-a931-ebeb9e6062a0".to_string()),
                ..CardFace::default()
            })
            .unwrap(),
        );
        export.insert(
            "lightning bolt".to_string(),
            serde_json::to_value(CardFace {
                name: "Lightning Bolt".to_string(),
                mana_cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 0,
                },
                card_type: CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Instant],
                    subtypes: vec![],
                },
                oracle_text: Some("Lightning Bolt deals 3 damage to any target.".to_string()),
                scryfall_oracle_id: Some("4457ed35-7c10-48c8-9776-456485fdf070".to_string()),
                ..CardFace::default()
            })
            .unwrap(),
        );
        let db = CardDatabase::from_json_str(&serde_json::to_string(&export).unwrap())
            .expect("printed cube card database loads");

        let entries = parse_cube_list(
            "1 Cogwork Librarian
10 Grizzly Bears
5 Lightning Bolt
",
        )
        .unwrap();
        let cube_cards = cube_cards_from_entries(&entries, &db).expect("cube cards resolve");
        assert_eq!(
            cube_cards
                .iter()
                .filter(|card| card.name == "Cogwork Librarian"
                    && card.draft_effect == Some(DraftEffect::AdditionalPick))
                .count(),
            1,
            "Cube import must derive AdditionalPick from printed Cogwork Librarian"
        );
        let source = CubePackSource::new(cube_cards);

        // Pick a deterministic seed where seat 0 opens printed Cogwork Librarian
        // in Pack 1 and opens a Pack 2 booster with at least two Grizzly Bears
        // and one Lightning Bolt.
        let make_session = |flow: DraftFlow, seed: u64| {
            let config = DraftConfig {
                flow,
                selection_policy: DraftSelectionPolicy::default(),
                clock_policy: DraftClockPolicy::default(),
                source: DraftSource::Cube {
                    id: "librarian-log-test".to_string(),
                    name: "Librarian Log Test".to_string(),
                },
                set_code: DraftSource::Cube {
                    id: "librarian-log-test".to_string(),
                    name: "Librarian Log Test".to_string(),
                }
                .set_code()
                .to_string(),
                kind: DraftKind::Quick,
                pod_size: 2,
                cards_per_pack: 4,
                pack_count: 2,
                min_deck_size: 4,
                addable_cards: DeckAddableCards::standard_basics(),
                rng_seed: seed,
                tournament_format: TournamentFormat::Swiss,
                pod_policy: PodPolicy::Competitive,
                spectator_visibility: SpectatorVisibility::default(),
            };
            let seats = vec![
                DraftSeat::Human {
                    player_id: PlayerId(0),
                    display_name: "Player 0".to_string(),
                },
                DraftSeat::Bot {
                    name: "Bot 1".to_string(),
                },
            ];
            let mut session = match flow {
                DraftFlow::LegacyBarrier => {
                    DraftSession::new(config, seats, "CUBE-LOG".to_string())
                }
                DraftFlow::FifoAsync => DraftSession::new_fifo(
                    config,
                    seats,
                    "CUBE-LOG".to_string(),
                    DraftSessionId("cube-log".to_string()),
                )
                .unwrap(),
            };
            apply_at(&mut session, DraftAction::StartDraft, Some(&source), 1).unwrap();
            session
        };

        let seed = (1u64..1000)
            .find(|&candidate| {
                let probe = make_session(DraftFlow::LegacyBarrier, candidate);
                let p0 = &probe.current_pack[0].as_ref().unwrap().0;
                let p1 = &probe.packs_by_seat[0][0].0;
                p0.iter().any(|c| c.name == "Cogwork Librarian")
                    && p1.iter().filter(|c| c.name == "Grizzly Bears").count() >= 2
                    && p1.iter().any(|c| c.name == "Lightning Bolt")
            })
            .expect(
                "deterministic seed deals Librarian in pack 1 and duplicate Bears + Bolt in pack 2",
            );

        for flow in [DraftFlow::LegacyBarrier, DraftFlow::FifoAsync] {
            let mut session = make_session(flow, seed);
            let mut librarian_id: Option<String> = None;
            let mut double_pick_step: Option<(usize, Vec<String>, String, String, String)> = None;

            while session.status == DraftStatus::Drafting {
                for seat in 0..2u8 {
                    if flow == DraftFlow::LegacyBarrier && session.seats_picked_this_round.get(seat)
                    {
                        continue;
                    }
                    let Some(pack) = session.head_pack(seat).cloned() else {
                        continue;
                    };
                    if pack.0.is_empty() {
                        continue;
                    }
                    let action = if seat == 0 {
                        if let Some(lib) = pack.0.iter().find(|c| c.name == "Cogwork Librarian") {
                            librarian_id = Some(lib.instance_id.clone());
                            match flow {
                                DraftFlow::LegacyBarrier => DraftAction::Pick {
                                    seat: 0,
                                    card_instance_ids: vec![lib.instance_id.clone()],
                                },
                                DraftFlow::FifoAsync => {
                                    let Some(DraftAction::Select {
                                        prompt_id,
                                        burned_card_instance_ids,
                                        ..
                                    }) = legal_auto_selection(&session, 0)
                                    else {
                                        unreachable!("seat 0 has a live prompt");
                                    };
                                    DraftAction::Select {
                                        seat: 0,
                                        prompt_id,
                                        picked_card_instance_ids: vec![lib.instance_id.clone()],
                                        burned_card_instance_ids,
                                        effect_card_instance_ids: Vec::new(),
                                    }
                                }
                            }
                        } else if double_pick_step.is_none()
                            && librarian_id.is_some()
                            && session.current_pack_number == 1
                        {
                            let bears: Vec<&DraftCardInstance> = pack
                                .0
                                .iter()
                                .filter(|c| c.name == "Grizzly Bears")
                                .collect();
                            let bolt = pack.0.iter().find(|c| c.name == "Lightning Bolt");
                            if let (Some(&first_bear), Some(&second_bear), Some(bolt)) =
                                (bears.first(), bears.get(1), bolt)
                            {
                                let effect_id = librarian_id.clone().unwrap();
                                let offered_before = ids(&pack);
                                let picked =
                                    vec![bolt.instance_id.clone(), first_bear.instance_id.clone()];
                                double_pick_step = Some((
                                    session.pick_log.len(),
                                    offered_before,
                                    first_bear.instance_id.clone(),
                                    second_bear.instance_id.clone(),
                                    bolt.instance_id.clone(),
                                ));
                                match flow {
                                    DraftFlow::LegacyBarrier => DraftAction::PickWithDraftEffect {
                                        seat: 0,
                                        effect_card_instance_id: effect_id,
                                        card_instance_ids: picked,
                                    },
                                    DraftFlow::FifoAsync => {
                                        let Some(DraftAction::Select {
                                            prompt_id,
                                            burned_card_instance_ids,
                                            ..
                                        }) = legal_auto_selection(&session, 0)
                                        else {
                                            unreachable!("seat 0 has a live prompt");
                                        };
                                        DraftAction::Select {
                                            seat: 0,
                                            prompt_id,
                                            picked_card_instance_ids: picked,
                                            burned_card_instance_ids,
                                            effect_card_instance_ids: vec![effect_id],
                                        }
                                    }
                                }
                            } else {
                                let last = pack.0.last().unwrap().instance_id.clone();
                                match flow {
                                    DraftFlow::LegacyBarrier => DraftAction::Pick {
                                        seat: 0,
                                        card_instance_ids: vec![last],
                                    },
                                    DraftFlow::FifoAsync => legal_auto_selection(&session, 0)
                                        .expect("seat 0 legal auto selection"),
                                }
                            }
                        } else {
                            let last = pack.0.last().unwrap().instance_id.clone();
                            match flow {
                                DraftFlow::LegacyBarrier => DraftAction::Pick {
                                    seat: 0,
                                    card_instance_ids: vec![last],
                                },
                                DraftFlow::FifoAsync => legal_auto_selection(&session, 0)
                                    .expect("seat 0 legal auto selection"),
                            }
                        }
                    } else {
                        match flow {
                            DraftFlow::LegacyBarrier => DraftAction::Pick {
                                seat,
                                card_instance_ids: vec![pack.0.last().unwrap().instance_id.clone()],
                            },
                            DraftFlow::FifoAsync => {
                                let Some(action) = legal_auto_selection(&session, seat) else {
                                    continue;
                                };
                                action
                            }
                        }
                    };
                    apply_at(&mut session, action, None, 1).unwrap();
                }
            }

            let librarian_id = librarian_id.expect("printed Cogwork Librarian was drafted");
            let (log_index, offered_before, picked_bear, passed_bear, picked_bolt) =
                double_pick_step
                    .expect("printed Cogwork Librarian was used on a duplicate booster");
            assert!(
                !offered_before.contains(&librarian_id),
                "the original booster did not contain Librarian before the effect fired"
            );

            let log = pick_log(&session).unwrap();
            let entry = &log[log_index];
            let logged_ids: Vec<String> = entry
                .offered
                .iter()
                .map(|item| item.card.instance_id.clone())
                .collect();
            assert_eq!(logged_ids, offered_before, "{flow:?}");

            let selection_of = |id: &str| {
                entry
                    .offered
                    .iter()
                    .find(|item| item.card.instance_id == id)
                    .map(|item| (item.card.name.as_str(), item.selection))
            };
            assert_eq!(
                selection_of(&picked_bear),
                Some(("Grizzly Bears", PickLogCardSelection::Picked)),
                "{flow:?}"
            );
            assert_eq!(
                selection_of(&passed_bear),
                Some(("Grizzly Bears", PickLogCardSelection::Passed)),
                "{flow:?}"
            );
            assert_eq!(
                selection_of(&picked_bolt),
                Some(("Lightning Bolt", PickLogCardSelection::Picked)),
                "{flow:?}"
            );
            assert!(
                selection_of(&librarian_id).is_none(),
                "{flow:?}: Librarian returned to booster must not appear as originally offered"
            );
        }
    }
}
