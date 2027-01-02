use super::*;
use crate::parser::oracle_util::normalize_card_name_refs;
use crate::types::ability::AttackRelationReading;
use insta::assert_json_snapshot;

// Full current MTGJSON Oracle text, shared only by the SHAPE tests in this module.
const SEARCH_PATHMAKER: &str = "Vigilance\nWhen this Vehicle enters, you may search your library for an artifact card and reveal it. Put it onto the battlefield if its mana value is 2 or less. Otherwise, put it into your hand. If you search your library this way, shuffle.\nCrew 2";
const SEARCH_FARMER: &str = "When this creature enters, search your library for a basic Plains card and reveal it. If an opponent controls more lands than you, put it onto the battlefield tapped. Otherwise, put it into your hand. Then shuffle.\nForetell {1}{W} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";
const SEARCH_RUIN: &str = "Devoid (This card has no color.)\nSearch your library for a basic land card and reveal it. You may put that card onto the battlefield tapped if you control a land named Wastes. Otherwise, put that card into your hand. Then shuffle.";
const SEARCH_CHEST: &str = "{4}, Sacrifice this artifact: Roll a d20.\n1 | Trapped! — You lose 3 life.\n2—9 | Create five Treasure tokens.\n10—19 | You gain 3 life and draw three cards.\n20 | Search your library for a card. If it's an artifact card, you may put it onto the battlefield. Otherwise, put that card into your hand. Then shuffle.";
const SEARCH_CHARM: &str = "Choose one —\n• Search your library for a creature or land card and reveal it. Put it onto the battlefield tapped if it's a land card. Otherwise, put it into your hand. Then shuffle.\n• Put a +1/+1 counter on target creature you control. It deals damage equal to its power to target creature you don't control.\n• Exile target artifact or enchantment.";
const REFUSED_ART_SEARCH: &str = "Search your library for a basic land card and reveal it. If there's a tree in its art, put it onto the battlefield tapped. Otherwise, put it into your hand. Then shuffle.";
const REFUSED_ART_GUARD: &str = "If there's a tree in its art, put it onto the battlefield tapped";
const REPRESENTED_FARMER_SEARCH: &str = "Search your library for a basic Plains card and reveal it. If an opponent controls more lands than you, put it onto the battlefield tapped. Otherwise, put it into your hand. Then shuffle.";
const ORESKOS_SEARCH: &str = "Search your library for up to X Plains cards, where X is the number of players who control more lands than you. Reveal those cards, put them into your hand, then shuffle.";
const PRISMATIC_SEARCH: &str = "Search your library for up to X basic land cards, where X is the number of colors among permanents you control. Reveal those cards, put them into your hand, then shuffle.";
const HELLKITE_BODY: &str = "Destroy target nonbasic land an opponent controls. Its controller searches their library for a basic land card, puts it onto the battlefield tapped with a stun counter on it, then shuffles.";

#[test]
fn magmatic_hellkite_has_one_tapped_stun_delivery_before_shuffle() {
    use crate::types::ability::LibraryInstructionActor;
    use crate::types::zones::EtbTapState;

    let oracle = format!(
        "Flying\nWhen this creature enters, destroy{} (If a permanent with a stun counter would become untapped, remove one from it instead.)",
        HELLKITE_BODY.strip_prefix("Destroy").unwrap()
    );
    let parsed = parse_card(&oracle, "Magmatic Hellkite", &["Flying"], &["Creature"]);
    assert!(parsed.extracted_keywords.contains(&Keyword::Flying));
    assert!(
        parsed.parse_warnings.is_empty(),
        "{:?}",
        parsed.parse_warnings
    );
    let [trigger] = parsed.triggers.as_slice() else {
        panic!("expected a single ETB trigger");
    };
    assert_eq!(trigger.mode, TriggerMode::ChangesZone);
    assert_eq!(trigger.valid_card, Some(TargetFilter::SelfRef));
    assert_eq!(trigger.destination, Some(Zone::Battlefield));
    let destroy = trigger.execute.as_deref().expect("destroy instruction");
    assert!(matches!(
        destroy.effect.as_ref(),
        Effect::Destroy {
            target: TargetFilter::Typed(TypedFilter { type_filters, controller: Some(ControllerRef::Opponent), properties }),
            cant_regenerate: false,
        } if type_filters.as_slice() == [TypeFilter::Land]
            && properties.as_slice() == [FilterProp::NotSupertype { value: Supertype::Basic }]
    ));
    let search = destroy
        .sub_ability
        .as_deref()
        .expect("land controller's search");
    assert!(matches!(
        search.effect.as_ref(),
        Effect::SearchLibrary {
            target_player: Some(TargetFilter::ParentTargetController),
            reveal: false,
            ..
        }
    ));
    let delivery = search.sub_ability.as_deref().expect("found-card delivery");
    assert!(matches!(
        delivery.effect.as_ref(),
        Effect::ChangeZone {
            actor: LibraryInstructionActor::Player { player: TargetFilter::ParentTarget },
            origin: Some(Zone::Library),
            destination: Zone::Battlefield,
            target: TargetFilter::Any,
            enter_tapped,
            enter_with_counters,
            enters_under: None,
            ..
        } if *enter_tapped == EtbTapState::from_legacy_bool(true)
            && enter_with_counters.as_slice() == [(CounterType::Stun, QuantityExpr::Fixed { value: 1 })]
    ));
    assert!(!delivery.forward_result);
    let shuffle = delivery
        .sub_ability
        .as_deref()
        .expect("independent shuffle");
    assert_eq!(
        *shuffle.effect,
        Effect::Shuffle {
            target: TargetFilter::ParentTargetController
        }
    );
    assert_eq!(shuffle.sub_link, SubAbilityLink::SequentialSibling);
    assert!(!shuffle.forward_result);
    assert!(shuffle.sub_ability.is_none());
}

#[test]
fn inherited_battlefield_search_carries_the_parsed_counter_list() {
    // SHAPE: no printed card has another counter list on this delivery, so the
    // Hellkite body is spliced with a counted and a two-element list.
    for (rider, expected) in [
        (
            "with two stun counters on it",
            vec![(CounterType::Stun, QuantityExpr::Fixed { value: 2 })],
        ),
        (
            "with a stun counter and a +1/+1 counter on it",
            vec![
                (CounterType::Stun, QuantityExpr::Fixed { value: 1 }),
                (CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 1 }),
            ],
        ),
    ] {
        let body = HELLKITE_BODY.replace("with a stun counter on it", rider);
        let ir = parse_effect_chain_ir_ability_root(
            &body,
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        let [_, search, put, _] = ir.clauses.as_slice() else {
            panic!("destroy, search, put, shuffle: {:?}", ir.clauses);
        };
        assert!(matches!(
            put.parsed.effect,
            Effect::ChangeZone { ref enter_with_counters, .. } if *enter_with_counters == expected
        ));
        assert!(matches!(
            search.disposition.intrinsic(),
            Some(ContinuationAst::SearchDestination { entry_counters, .. }) if *entry_counters == expected
        ));
        let lowered = lower_effect_chain_ir(&ir);
        let delivery = std::iter::successors(Some(&lowered), |def| def.sub_ability.as_deref())
            .nth(2)
            .expect("found-card delivery");
        assert!(matches!(
            delivery.effect.as_ref(),
            Effect::ChangeZone { enter_with_counters, .. } if *enter_with_counters == expected
        ));
    }
}

/// CR 122.6: a self-search whose own put clause has a counter rider lowers to one
/// delivery carrying it (Captain Jean-Luc Picard, Neoform).
#[test]
fn self_search_put_carries_its_counter_rider() {
    let put_counters = |oracle: &str, name: &str, card_type: &str| {
        let parsed = parse_card(oracle, name, &[], &[card_type]);
        assert!(
            parsed.parse_warnings.is_empty(),
            "{name}: {:?}",
            parsed.parse_warnings
        );
        let [ability] = parsed.abilities.as_slice() else {
            panic!("{name}: one ability: {:?}", parsed.abilities);
        };
        let chain: Vec<&Effect> =
            std::iter::successors(Some(ability), |def| def.sub_ability.as_deref())
                .map(|def| def.effect.as_ref())
                .collect();
        let [Effect::SearchLibrary { .. }, Effect::ChangeZone {
            origin: Some(Zone::Library),
            destination: Zone::Battlefield,
            enter_with_counters,
            ..
        }, Effect::Shuffle { .. }] = chain.as_slice()
        else {
            panic!("{name}: search, one put, shuffle: {chain:?}");
        };
        enter_with_counters.clone()
    };
    for (oracle, name, card_type, expected) in [
        (
            "Other creatures you control get +1/+1.\nWhenever you cast a creature or Spacecraft spell, create a 1/1 red Officer creature token.\nTap seven untapped Officers you control: Search your library for a Spacecraft card, put it onto the battlefield with seven charge counters on it, then shuffle.",
            "Captain Jean-Luc Picard",
            "Creature",
            (CounterType::Generic("charge".to_string()), QuantityExpr::Fixed { value: 7 }),
        ),
        (
            "As an additional cost to cast this spell, sacrifice a creature.\nSearch your library for a creature card with mana value equal to 1 plus the sacrificed creature's mana value, put that card onto the battlefield with an additional +1/+1 counter on it, then shuffle.",
            "Neoform",
            "Sorcery",
            (CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 1 }),
        ),
    ] {
        assert_eq!(put_counters(oracle, name, card_type), [expected], "{name}");
    }
}

/// CR 608.2c: The Legend of Arena states its counters in the sentence after the
/// search. The put does not take them, and that sentence stays unsupported.
#[test]
fn search_put_does_not_read_counters_from_the_next_sentence() {
    let parsed = crate::parser::oracle::parse_oracle_text(
        "The Legend of Arena can be your commander.\nI, II — Create a 2/1 red Human Wizard creature token. Spells you cast this turn cost {1} less to cast for each Wizard you control.\nIII — Search your library for a planeswalker card, put it onto the battlefield, then shuffle your library. It enters with an additional loyalty counter on it for each Wizard you control.",
        "The Legend of Arena",
        &[],
        &["Enchantment".to_string()],
        &["Saga".to_string()],
    );
    let chapter = parsed
        .triggers
        .iter()
        .find(|trigger| trigger.saga_chapter == Some(3))
        .and_then(|trigger| trigger.execute.as_deref())
        .expect("chapter III");
    let chain: Vec<&Effect> =
        std::iter::successors(Some(chapter), |def| def.sub_ability.as_deref())
            .map(|def| def.effect.as_ref())
            .collect();
    let puts: Vec<_> = chain
        .iter()
        .filter_map(|effect| match effect {
            Effect::ChangeZone {
                enter_with_counters,
                ..
            } => Some(enter_with_counters),
            _ => None,
        })
        .collect();
    assert!(
        matches!(puts.as_slice(), [counters] if counters.is_empty()),
        "one put without counters: {chain:?}"
    );
    assert!(
        chain
            .iter()
            .any(|effect| matches!(effect, Effect::Unimplemented { .. })),
        "the counter sentence stays unsupported: {chain:?}"
    );
}

#[test]
fn inherited_battlefield_search_represents_only_the_ordinary_adjacent_delivery() {
    let parse = |body: &str| {
        parse_effect_chain_ir_ability_root(body, AbilityKind::Spell, &mut ParseContext::default())
    };
    let ir = parse(HELLKITE_BODY);
    let [destroy, search, put, shuffle] = ir.clauses.as_slice() else {
        panic!("destroy, search, put, shuffle: {:?}", ir.clauses);
    };
    assert!(
        matches!(chain_declared_slot_registry(std::slice::from_ref(destroy)),
            DeclaredSlotRegistry::Known(slots) if matches!(slots.as_slice(), [DeclaredSlotEntry { index: Some(0), .. }])
        )
    );
    assert_eq!(search.id, ClauseId(destroy.id.0 + 1));
    assert!(matches!(
        search.disposition.intrinsic(),
        Some(ContinuationAst::SearchDestination {
            entry_counters,
            ..
        }) if entry_counters.as_slice() == [(CounterType::Stun, QuantityExpr::Fixed { value: 1 })]
    ));
    let span = put.source.span();
    assert_eq!(
        &HELLKITE_BODY[span.start_byte..span.end_byte],
        "puts it onto the battlefield tapped with a stun counter on it"
    );
    assert_eq!(put.boundary, Some(ClauseBoundary::Then));
    assert!(matches!(
        put.disposition.followup(),
        Some(ContinuationAst::SearchResultClauseHandled)
    ));
    assert_eq!(
        shuffle.incoming_link,
        Some(SubAbilityLink::SequentialSibling)
    );

    // Synthetic variants of Hellkite isolate actor, adjacency, and the put shell.
    for (tail, shuffle_actor, draw, guarded) in [
        ("puts it onto the battlefield tapped with a stun counter on it, then you shuffle.", TargetFilter::Controller, false, false),
        ("puts it onto the battlefield tapped with a stun counter on it, then draws a card, then shuffles.", TargetFilter::ParentTargetController, true, false),
        ("puts it onto the battlefield tapped with a stun counter on it if it's your turn, then shuffles.", TargetFilter::ParentTargetController, false, true),
    ] {
        let body = format!("Destroy target nonbasic land an opponent controls. Its controller searches their library for a basic land card, {tail}");
        let ir = parse(&body);
        let [_, search, put, rest @ ..] = ir.clauses.as_slice() else {
            panic!("search and put must reach the gate: {:?}", ir.clauses);
        };
        assert!(matches!(search.disposition.intrinsic(),
            Some(ContinuationAst::SearchDestination { destination: Zone::Battlefield, entry_counters, .. }) if entry_counters.is_empty()
        ));
        assert!(matches!(put.parsed.effect, Effect::ChangeZone { destination: Zone::Battlefield, .. }));
        assert!(matches!(put.disposition, ClauseDisposition::Emit { followup: None, intrinsic: None }));
        if guarded {
            assert!(put.condition.is_some() || put.parsed.condition.is_some());
        }
        let shuffle = rest.last().expect("printed shuffle must reach ordinary lowering");
        assert_eq!(shuffle.parsed.effect, Effect::Shuffle { target: shuffle_actor });
        assert!(matches!(shuffle.disposition, ClauseDisposition::Emit { followup: None, intrinsic: None }));
        assert_eq!(rest.len(), if draw { 2 } else { 1 });
        if draw {
            assert!(matches!(rest[0].parsed.effect, Effect::Draw { .. }));
        }
        for (previous, clause) in ir.clauses.iter().zip(ir.clauses.iter().skip(1)) {
            assert!(clause.incoming_link.is_none());
            assert_eq!(clause.incoming_link(previous.boundary), sub_link_after_boundary(previous.boundary));
        }
        let lowered = lower_effect_chain_ir(&ir);
        let mut lowered_followers =
            std::iter::successors(Some(&lowered), |def| def.sub_ability.as_deref()).skip(3);
        for (previous, expected) in ir.clauses[1..].iter().zip(&ir.clauses[2..]) {
            let actual = lowered_followers.next().expect("ordinary follower lowers");
            assert_eq!(actual.effect.as_ref(), &expected.parsed.effect);
            assert_eq!(actual.sub_link, sub_link_after_boundary(previous.boundary));
        }
        assert!(lowered_followers.next().is_none());
    }
}

#[test]
fn inherited_battlefield_search_declines_a_finalized_put_shell() {
    // SHAPE: Magmatic Hellkite supplies the verbatim search, put, and shuffle.
    // Leading-duration expansion declines subject-inheriting conjuncts, so
    // supply its typed output at the existing parser seam. The put text still
    // provides the same delivery evidence, and ClauseDraft::push stamps the shell.
    let ir = parse_effect_chain_ir_body(
        HELLKITE_BODY,
        AbilityKind::Spell,
        &mut ParseContext::default(),
        0,
        None,
        None,
        |chunks, ctx| {
            let mut chunks = sequence::expand_leading_duration_chunks(chunks, ctx);
            let [_, _, put, _] = chunks.as_mut_slice() else {
                panic!("expected destroy, search, put, and shuffle");
            };
            put.leading_duration = Some(Duration::UntilEndOfTurn);
            chunks
        },
    );
    let [_, search, put, shuffle] = ir.clauses.as_slice() else {
        panic!(
            "expected destroy, search, put, and shuffle: {:?}",
            ir.clauses
        );
    };
    assert_eq!(put.parsed.duration, Some(Duration::UntilEndOfTurn));
    assert_uncommitted_battlefield_search(search, put, shuffle);
}

#[test]
fn inherited_battlefield_search_declines_a_delayed_payload() {
    // SHAPE: prepend Codie's delayed installer to Magmatic Hellkite's body
    // to exercise delayed placement with the printed search-delivery shape.
    let body = format!(
        "When you next cast a spell this turn, exile cards from the top of your library \
         until you exile an instant or sorcery card with lesser mana value. {HELLKITE_BODY}"
    );
    let ir =
        parse_effect_chain_ir_ability_root(&body, AbilityKind::Spell, &mut ParseContext::default());
    let [installer, destroy, search, put, shuffle] = ir.clauses.as_slice() else {
        panic!(
            "expected a delayed installer and four clauses: {:?}",
            ir.clauses
        );
    };
    assert!(matches!(
        installer.parsed.effect,
        Effect::CreateDelayedTrigger { .. }
    ));
    assert_eq!(put.placement, ClausePlacement::NestedInDelayedPayload);
    assert_uncommitted_battlefield_search(search, put, shuffle);
    assert_eq!(
        search.incoming_link(destroy.boundary),
        SubAbilityLink::SequentialSibling
    );
}

#[test]
fn inherited_battlefield_search_stays_uncommitted_in_a_reminted_guarded_body() {
    // SHAPE: Magmatic Hellkite is the nearest printed search. Use an outer
    // conditional to exercise the flattening path with its same delivery rider.
    let body = "Draw a card. If it's your turn, destroy target nonbasic land an opponent controls, then its controller searches their library for a basic land card, puts it onto the battlefield tapped with a stun counter on it, then shuffles.";
    let ir =
        parse_effect_chain_ir_ability_root(body, AbilityKind::Spell, &mut ParseContext::default());
    let [draw, destroy, search, put, shuffle] = ir.clauses.as_slice() else {
        panic!("expected draw and four guarded clauses: {:?}", ir.clauses);
    };
    assert!(matches!(draw.parsed.effect, Effect::Draw { .. }));
    assert!(matches!(destroy.parsed.effect, Effect::Destroy { .. }));
    assert!(destroy.condition.is_some());
    for (offset, clause) in [destroy, search, put, shuffle].into_iter().enumerate() {
        assert_eq!(clause.condition, destroy.condition);
        assert_eq!(clause.id, ClauseId(draw.id.0 + 1 + offset as u32));
        let span = clause.source.span();
        assert_eq!(
            clause.source.fragment(),
            Some(&body[span.start_byte..span.end_byte])
        );
    }
    assert_uncommitted_battlefield_search(search, put, shuffle);
    assert_eq!(
        search.incoming_link(destroy.boundary),
        SubAbilityLink::ContinuationStep
    );
}

fn assert_uncommitted_battlefield_search(search: &ClauseIr, put: &ClauseIr, shuffle: &ClauseIr) {
    use crate::types::ability::LibraryInstructionActor;

    assert!(matches!(
        search.disposition,
        ClauseDisposition::Emit {
            followup: None,
            intrinsic: Some(ContinuationAst::SearchDestination {
                destination: Zone::Battlefield,
                enters_under: EntersUnderSpec::Default,
                enter_tapped: true,
                reveal: false,
                attach_host: None,
                actor: LibraryInstructionActor::Controller,
                ref entry_counters,
            }),
        } if entry_counters.is_empty()
    ));
    assert!(matches!(
        put.parsed.effect,
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            ..
        }
    ));
    assert_eq!(
        shuffle.parsed.effect,
        Effect::Shuffle {
            target: TargetFilter::ParentTargetController
        }
    );
    for follower in [put, shuffle] {
        assert!(matches!(
            follower.disposition,
            ClauseDisposition::Emit {
                followup: None,
                intrinsic: None
            }
        ));
    }
    for clause in [search, put, shuffle] {
        assert_eq!(clause.incoming_link, None);
    }
    assert_eq!(
        put.incoming_link(search.boundary),
        SubAbilityLink::ContinuationStep
    );
    assert_eq!(
        shuffle.incoming_link(put.boundary),
        SubAbilityLink::ContinuationStep
    );
}

// Chapter IV of The Hunger Tide Rises reads “Sacrifice any number of creatures.
// Search your library and/or graveyard for a creature card with mana value
// less than or equal to the number of creatures sacrificed this way and put
// it onto the battlefield. If you search your library this way, shuffle.”
// The cap comes from the sacrifice, and a graveyard-only search must not
// shuffle. The pinned base retains the cap and emits an unconditional shuffle.
// This control belongs to the exact-base export comparison. So do the
// following controls whose printed delivery is only partly represented there:
//
// Caravan Vigil says morbid “You may put that card onto the battlefield
// instead of putting it into your hand if a creature died this turn.” The
// default reveal/Hand/shuffle resolves, but the morbid override is a gap.
// Nazahn says “If you reveal a card named Hammer of Nazahn this way, put it
// onto the battlefield. Otherwise, put that card into your hand.” Its named
// guard is now represented: both moves, with the shuffle in both branches.
// Ajani's Aid says “reveal it, and put it into your hand. If you search your
// library this way, shuffle.” The base has an extra Hand move and a shuffle
// with no library-search gate. Agency Outfitter, Arachnus Spinner, and Finale
// of Devastation likewise print “If you search your library this way, shuffle”
// after a multi-zone search; their base shuffles have no such gate. Arachnus
// Spinner also prints one delivery attached to the selected creature, while
// its base chain has a second Battlefield move after the attachment.
// The base Agency Outfitter still searches the three printed zones for
// Magnifying Glass and/or Thinking Cap and puts the finds onto the
// battlefield, but caps the search at one match. The base Ajani's Aid
// preserves the optional named search of Library and Graveyard. Finale
// preserves its creature mana-value cap and the separate “If X is 10 or more”
// bonus and haste instruction.
// Verdant Crescendo prints a tapped Battlefield move for the first land
// search, followed by the named Nissa search, reveal, Hand move, and shuffle.
// The base printed-text parse uses a tapped Battlefield move after both searches.
//
// The same export comparison covers these supported controls.
// - Archdruid's Charm says “Put it onto the battlefield tapped if it's a land
//   card. Otherwise, put it into your hand. Then shuffle.” The base has a
//   land check, distinct destinations, and a shuffle in either branch.
// - Ruin in Their Wake says “You may put that card onto the battlefield tapped
//   if you control a land named Wastes. Otherwise, put that card into your
//   hand.” The base has the Wastes check, optional tapped move, Hand
//   alternative, and a shuffle after either move.
// - Living Wish says “You may reveal a creature or land card you own from
//   outside the game and put it into your hand. Exile Living Wish.” The base
//   outside-game search owns optional Hand delivery. Exile is independent.
// - Assassin's Trophy and Cleansing Wildfire have “Its controller may search
//   their library for a basic land card.” Both base searches and shuffles
//   name that player. Trophy has ordinary Battlefield delivery, and
//   Wildfire prints a tapped move and a separate “Draw a card.” Both remain
//   in the Wildfire chain.
// - Field of Ruin has “Each player searches their library for a basic land
//   card, puts it onto the battlefield, then shuffles.” The base keeps the
//   per-player search, Battlefield delivery, and shuffle scope.
// - Winds of Abandon has “Those players put those cards onto the battlefield
//   tapped, then shuffle.” The base keeps its scoped search, tapped move,
//   and shuffle.
// - Loyal Inventor has “Put that card into your hand if you control an
//   Assassin. Otherwise, put that card on top of your library.” The base
//   reveal and shuffle precede the two possible deliveries.

#[test]
fn locally_bound_plural_search_has_one_hand_delivery() {
    for (name, oracle, body, ty) in [
        ("Oreskos Explorer", format!("When this creature enters, {ORESKOS_SEARCH}"), ORESKOS_SEARCH, "Creature"),
        ("Prismatic Undercurrents", format!("Vivid — When this enchantment enters, {PRISMATIC_SEARCH}\nYou may play an additional land on each of your turns."), PRISMATIC_SEARCH, "Enchantment"),
    ] {
        let parsed = parse_card(&oracle, name, &[], &[ty]);
        let [trigger] = parsed.triggers.as_slice() else {
            panic!("{name} must have one ETB trigger");
        };
        assert_eq!(trigger.mode, TriggerMode::ChangesZone);
        assert_eq!(trigger.valid_card, Some(TargetFilter::SelfRef));
        assert_eq!(trigger.origin, None);
        assert_eq!(trigger.destination, Some(Zone::Battlefield));
        let root = trigger.execute.as_deref().expect("ETB body");
        let Effect::SearchLibrary {
            count: QuantityExpr::UpTo { max },
            reveal: true,
            target_player: None | Some(TargetFilter::Controller),
            ..
        } = root.effect.as_ref() else {
            panic!("controller search with a public reveal: {:?}", root.effect);
        };
        match ty {
            "Creature" => assert!(matches!(max.as_ref(), QuantityExpr::Ref { qty: QuantityRef::PlayerCount { .. } })),
            _ => {
                assert!(matches!(max.as_ref(), QuantityExpr::Ref { qty: QuantityRef::DistinctColorsAmong { .. } }));
                assert!(parsed.statics.iter().any(|ability| matches!(ability.mode, crate::types::statics::StaticMode::MayPlayAdditionalLand)));
            }
        }
        let delivery = root.sub_ability.as_deref().expect("delivery");
        assert!(matches!(
            delivery.effect.as_ref(),
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Library),
                destination: Zone::Hand,
                target: TargetFilter::Any,
                ..
            }
        ));
        let shuffle = delivery.sub_ability.as_deref().expect("shuffle");
        assert_eq!(*shuffle.effect, Effect::Shuffle { target: TargetFilter::Controller });
        assert!(shuffle.sub_ability.is_none());

        let ir = parse_effect_chain_ir(body, AbilityKind::Spell, &mut ParseContext::default());
        let [search, reveal, put, _shuffle] = ir.clauses.as_slice() else {
            panic!("search, reveal, put, shuffle: {:?}", ir.clauses);
        };
        assert!(search.where_x_expression.is_some());
        assert!(matches!(search.parsed.effect, Effect::SearchLibrary { count: QuantityExpr::UpTo { ref max }, .. }
            if matches!(max.as_ref(), QuantityExpr::Ref { qty: QuantityRef::Variable { name } } if name == "X")));
        assert!(matches!(search.disposition.intrinsic(), Some(ContinuationAst::SearchDestination { destination: Zone::Hand, reveal: true, .. })));
        assert_eq!(reveal.source.fragment(), Some("Reveal those cards"));
        assert_eq!(put.source.fragment(), Some("put them into your hand"));
        let span = put.source.span();
        assert_eq!(&body[span.start_byte..span.end_byte], "put them into your hand");
        assert!(matches!(put.disposition.followup(), Some(ContinuationAst::SearchResultClauseHandled)));
    }
}

#[test]
fn plural_hand_delivery_preserves_fixed_optional_and_alternate_searches() {
    const X: &str =
        " up to X Plains cards, where X is the number of players who control more lands than you";
    const DELIVERY: &str = "Reveal those cards, put them into your hand, then shuffle.";
    // Nissa's Triumph has a fixed maximum and an alternate owner. Tithe's
    // optional search is conditional and secondary. Aang's Journey folds the
    // kicker alternative but has fixed quantities. Isolate each axis here.
    //
    // The export comparison checks the full entries for the printed controls.
    // - Aang's Journey says “If this spell was kicked, instead search ... for a
    //   basic land card and a Shrine card.” Only the chosen search supplies
    //   the shared reveal, Hand move, and shuffle. Both base branches carry
    //   an extra delivery, ahead of the independent two-life instruction.
    // - Conflux, Gem of Becoming, and Shard Convergence name separate cards
    //   by color or basic land subtype. “Reveal those cards, put them into
    //   your hand, then shuffle” covers the chosen occurrences from the
    //   independent quotas. The base has MatchEachFilter and an extra move.
    // - Nissa's Encouragement prints “Search your library and graveyard”
    //   for three exact names. The base retains the named quotas and an extra
    //   move but drops the graveyard.
    // - Nissa's Triumph prints “If you control a Nissa planeswalker, instead
    //   search your library for up to three land cards.” One fixed cap
    //   governs the find, followed by reveal, delivery, and shuffle. The
    //   base retains the two caps but lacks the ordinary branch reveal.
    // - Tithe prints “If target opponent controls more lands than you, you
    //   may search your library for an additional Plains card.” The second
    //   find requires the comparison. The base emits both search heads,
    //   drops the comparison, and emits an extra delivery.
    for (head, optional, alternate, variable) in [
        ("Search your library for up to two Plains cards".to_owned(), false, false, false),
        (format!("You may search your library for{X}"), true, false, true),
        (format!("Search your library for{X}. If this spell was kicked, instead search your library for{X}"), false, true, true),
    ] {
        let text = format!("{head}. {DELIVERY}");
        let ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ParseContext::default());
        let searches: Vec<_> = ir.clauses.iter().filter(|clause| matches!(clause.parsed.effect, Effect::SearchLibrary { .. })).collect();
        assert_eq!(searches.len(), if alternate { 2 } else { 1 }, "{text}: {:?}", ir.clauses);
        let primary = searches[0];
        assert_eq!(primary.is_optional || primary.parsed.optional, optional);
        assert!(matches!(primary.parsed.effect, Effect::SearchLibrary { count: QuantityExpr::UpTo { ref max }, .. }
            if if variable { matches!(max.as_ref(), QuantityExpr::Ref { qty: QuantityRef::Variable { .. } }) }
            else { matches!(max.as_ref(), QuantityExpr::Fixed { value: 2 }) }));
        let put = ir.clauses.iter().find(|clause| clause.source.fragment() == Some("put them into your hand")).expect("typed Hand candidate at its source clause");
        let span = put.source.span();
        assert_eq!(&text[span.start_byte..span.end_byte], "put them into your hand");
        assert!(matches!(put.parsed.effect, Effect::ChangeZone { destination: Zone::Hand, .. }));
        if alternate {
            assert!(matches!(searches[1].disposition, ClauseDisposition::FoldSearchIntoElse { .. }));
            let put_position = ir.clauses.iter().position(|clause| clause.id == put.id).unwrap();
            assert_eq!(
                adjacent_search_result_owners(&ir.clauses[..put_position], &ParseContext::default(), Some(AnaphorNumber::Plural)),
                Some(vec![searches[1].id, primary.id])
            );
        }
        assert!(matches!(put.disposition, ClauseDisposition::Emit { .. }));
    }
}

#[test]
fn hand_restatement_keeps_the_singular_legacy_contract() {
    let prior = [
        serde_json::from_value(serde_json::json!({
            "type": "ChangeZone", "origin": "Library", "destination": "Hand"
        }))
        .unwrap(),
        Effect::SearchOutsideGame {
            filter: TargetFilter::Any,
            count: QuantityExpr::Fixed { value: 1 },
            reveal: true,
            destination: Zone::Hand,
            source_pool: Default::default(),
            selection_constraint: Default::default(),
            opponent_choice: None,
        },
    ];
    for effect in prior {
        let mut ctx = ParseContext::default();
        for input in [" put it into your hand ", "put that card into your hand"] {
            assert!(matches!(
                parse_followup_continuation_ast(input, &effect, &mut ctx),
                Some(ContinuationAst::SearchResultClauseHandled)
            ));
        }
        for input in [
            "you put it into your hand",
            "put it into your hand.",
            "put them into your hand",
        ] {
            assert!(
                parse_followup_continuation_ast(input, &effect, &mut ctx).is_none(),
                "{input}"
            );
        }
    }
}

#[test]
fn scoped_or_guarded_reveal_does_not_own_the_plural_hand_clause() {
    const X: &str = "for up to X Plains cards, where X is the number of players who control more lands than you";
    // Collective Voyage uses a scoped search with Battlefield delivery and a
    // join-forces-derived X. Keep the scalar X and Hand grammar here to test
    // the scope refusal. The second case adds a gate only to the reveal.
    for (head, reveal, scoped) in [
        (
            "Each player searches their library",
            "Reveal those cards",
            true,
        ),
        ("Search your library", "You may reveal those cards", false),
    ] {
        let text = format!("{head} {X}. {reveal}, put them into your hand, then shuffle.");
        let ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ParseContext::default());
        let [search, reveal, put, _shuffle] = ir.clauses.as_slice() else {
            panic!(
                "expected the search, reveal, put, and shuffle clauses: {:?}",
                ir.clauses
            );
        };
        assert!(matches!(search.parsed.effect, Effect::SearchLibrary { .. }));
        assert!(search.where_x_expression.is_some());
        assert!(matches!(
            search.disposition.intrinsic(),
            Some(ContinuationAst::SearchDestination {
                destination: Zone::Hand,
                ..
            })
        ));
        let source = put.source.fragment().expect("written put clause");
        assert_eq!(source, "put them into your hand");
        assert!(is_plural_hand_delivery(source, &put.parsed.effect));
        assert!(
            matches!(put.disposition, ClauseDisposition::Emit { .. }),
            "{text}: put disposition was {:?}",
            put.disposition
        );
        if scoped {
            assert!(search.player_scope.is_some());
            assert!(matches!(
                reveal.disposition.followup(),
                Some(ContinuationAst::SearchResultClauseHandled)
            ));
        } else {
            assert!(reveal.is_optional || reveal.parsed.optional);
            assert!(matches!(reveal.disposition, ClauseDisposition::Emit { .. }));
        }
    }
}

#[test]
fn inherited_x_does_not_own_the_plural_hand_clause() {
    // Nylea's Intervention gets X from its casting cost. This synthetic
    // variant specifically exercises propagation from a sibling instruction
    // while keeping search, reveal, and put adjacent.
    let text = "Search your library for up to X Plains cards, then reveal those cards, put them into your hand, then gain X life, where X is the number of players who control more lands than you.";
    let ir = parse_effect_chain_ir(text, AbilityKind::Spell, &mut ParseContext::default());
    let [search, reveal, put, _life] = ir.clauses.as_slice() else {
        panic!(
            "expected separate instructions in one sentence: {:?}",
            ir.clauses
        );
    };
    let Effect::SearchLibrary {
        count: QuantityExpr::UpTo { max },
        ..
    } = &search.parsed.effect
    else {
        panic!("scalar search: {:?}", search.parsed.effect);
    };
    assert!(matches!(
        max.as_ref(),
        QuantityExpr::Ref {
            qty: QuantityRef::Variable { .. }
        }
    ));
    assert_eq!(
        search.source.fragment(),
        Some("Search your library for up to X Plains cards")
    );
    assert!(matches!(
        lower::apply_where_x_quantity_expression(max.as_ref().clone(), search.where_x_binding()),
        Some(QuantityExpr::Ref {
            qty: QuantityRef::PlayerCount { .. }
        })
    ));
    assert!(matches!(
        reveal.disposition.followup(),
        Some(ContinuationAst::SearchResultClauseHandled)
    ));
    assert!(is_plural_hand_delivery(
        put.source.fragment().unwrap(),
        &put.parsed.effect
    ));
    assert!(matches!(put.disposition, ClauseDisposition::Emit { .. }));
}

#[test]
fn implicit_tracked_set_hand_recall_preserves_legacy_referents() {
    for (referent, expected) in [
        ("that card", true),
        ("it", true),
        ("them", true),
        ("those cards", false),
    ] {
        let clause = format!("put {referent} into your hand");
        assert!(sequence::parse_put_into_your_hand_prefix(&clause).is_ok());
        assert_eq!(
            contains_implicit_tracked_set_pronoun(&clause),
            expected,
            "{clause}"
        );
    }
}

#[test]
fn plural_hand_delivery_requires_adjacent_agreement_and_full_put_source() {
    const SEARCH: &str = "Search your library for up to X Plains cards, where X is the number of players who control more lands than you.";
    // SHAPE: Oreskos Explorer is the nearest printed locally bound search. No printed card combines its local X binding with "Reveal them, put those cards into your hand." Diabolic Revelation supplies the printed demonstrative Hand wording and gets X from its mana cost.
    let demonstrative =
        format!("{SEARCH} Reveal them, put those cards into your hand, then shuffle.");
    let ir = parse_effect_chain_ir(
        &demonstrative,
        AbilityKind::Spell,
        &mut ParseContext::default(),
    );
    let [_, _, put, _] = ir.clauses.as_slice() else {
        panic!("expected four written clauses: {:?}", ir.clauses);
    };
    assert_eq!(
        put.source.fragment(),
        Some("put those cards into your hand")
    );
    assert!(
        is_plural_hand_delivery(put.source.fragment().unwrap(), &put.parsed.effect),
        "typed demonstrative delivery: {:?}",
        put.parsed.effect
    );
    assert!(matches!(
        put.disposition.followup(),
        Some(ContinuationAst::SearchResultClauseHandled)
    ));
    for (tail, complete_put) in [
        ("Reveal it, put them into your hand, then shuffle.", true),
        (
            "Reveal those cards. Draw a card. Put them into your hand, then shuffle.",
            true,
        ),
        (
            "Reveal those cards, put them into your hand tapped, then shuffle.",
            false,
        ),
        (
            "Reveal those cards. You may put them into your hand. Then shuffle.",
            false,
        ),
    ] {
        let text = format!("{SEARCH} {tail}");
        let ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ParseContext::default());
        assert!(matches!(
            ir.clauses[0].parsed.effect,
            Effect::SearchLibrary { .. }
        ));
        assert!(matches!(
            ir.clauses[1].disposition.followup(),
            Some(ContinuationAst::SearchResultClauseHandled)
        ));
        let put = &ir.clauses[ir.clauses.len() - 2];
        assert!(matches!(
            put.parsed.effect,
            Effect::ChangeZone {
                destination: Zone::Hand,
                ..
            }
        ));
        let fragment = put.source.fragment().expect("written Hand instruction");
        let span = put.source.span();
        assert_eq!(&text[span.start_byte..span.end_byte], fragment);
        assert_eq!(
            is_plural_hand_delivery(fragment, &put.parsed.effect),
            complete_put
        );
        assert!(matches!(put.disposition, ClauseDisposition::Emit { .. }));
    }
}

#[test]
fn plural_hand_delivery_declines_duration_on_reveal_or_put() {
    // SHAPE: Oreskos Explorer is the nearest printed search. No printed
    // equivalent carries a duration on its reveal or move. Model the typed
    // output of leading-duration expansion while keeping its verbatim spans.
    for modified in [None, Some(1), Some(2)] {
        let ir = parse_effect_chain_ir_body(
            ORESKOS_SEARCH,
            AbilityKind::Spell,
            &mut ParseContext::default(),
            0,
            None,
            None,
            |chunks, ctx| {
                let mut chunks = sequence::expand_leading_duration_chunks(chunks, ctx);
                if let Some(index) = modified {
                    chunks[index].leading_duration = Some(Duration::UntilEndOfTurn);
                }
                chunks
            },
        );
        let [search, reveal, put, _shuffle] = ir.clauses.as_slice() else {
            panic!(
                "expected search, reveal, put, and shuffle: {:?}",
                ir.clauses
            );
        };
        assert!(search.where_x_expression.is_some());
        assert!(matches!(
            search.disposition.intrinsic(),
            Some(ContinuationAst::SearchDestination {
                destination: Zone::Hand,
                reveal: true,
                ..
            })
        ));
        assert!(matches!(
            reveal.disposition.followup(),
            Some(ContinuationAst::SearchResultClauseHandled)
        ));
        for (index, clause, source) in [
            (1, reveal, "Reveal those cards"),
            (2, put, "put them into your hand"),
        ] {
            assert_eq!(clause.source.fragment(), Some(source));
            let span = clause.source.span();
            assert_eq!(&ORESKOS_SEARCH[span.start_byte..span.end_byte], source);
            assert_eq!(
                clause.parsed.duration,
                (modified == Some(index)).then_some(Duration::UntilEndOfTurn)
            );
        }
        assert!(is_plural_hand_delivery(
            put.source.fragment().unwrap(),
            &put.parsed.effect
        ));
        if modified.is_some() {
            assert!(
                matches!(put.disposition, ClauseDisposition::Emit { .. }),
                "duration on chunk {modified:?} must prevent absorption: {:?}",
                put.disposition
            );
        } else {
            assert!(matches!(
                put.disposition.followup(),
                Some(ContinuationAst::SearchResultClauseHandled)
            ));
        }
    }
}

/// SHAPE — CR 608.2c: the rejected guard keeps its complete source unit and
/// its minted identity, while the actual search/reveal and later work survive.
#[test]
fn unsupported_search_result_guard_retains_its_original_clause_identity() {
    // Selfie Preservation's complete printed rules text.
    let text = REFUSED_ART_SEARCH;
    let guard = "If there's a tree in its art, put it onto the battlefield tapped";
    let otherwise = "Otherwise, put it into your hand";
    let ir = parse_effect_chain_ir(text, AbilityKind::Spell, &mut ParseContext::default());
    let producer = ir
        .clauses
        .iter()
        .find(|clause| matches!(clause.parsed.effect, Effect::SearchLibrary { .. }))
        .expect("actual source search");
    let mut previous_id = producer.id;
    let mut previous_end = producer.source.span().end_byte;
    for fragment in [guard, otherwise] {
        let gap = ir
            .clauses
            .iter()
            .find(|clause| clause.parsed.effect.unimplemented_description() == Some(fragment))
            .expect("each complete refused source clause has its own gap");
        assert!(previous_id < gap.id);
        assert!(previous_end < gap.source.span().start_byte);
        assert_eq!(gap.source.fragment(), Some(fragment));
        assert_eq!(
            gap.source.span().precision,
            crate::parser::oracle_ir::doc::SpanPrecision::ChainRelative
        );
        assert_eq!(
            &text[gap.source.span().start_byte..gap.source.span().end_byte],
            fragment
        );
        assert_eq!(gap.boundary, Some(ClauseBoundary::Sentence));
        assert_eq!(
            gap.parsed,
            parsed_clause(Effect::unimplemented("search_result_condition", fragment))
        );
        assert!(matches!(
            gap.disposition,
            ClauseDisposition::Emit {
                intrinsic: None,
                followup: None
            }
        ));
        // The reset authority covers ALL executable metadata, including
        // optional/condition, sub/else, target, choice and group fields.
        let mut scrubbed = gap.clone();
        scrubbed.replace_with_gap("search_result_condition");
        assert_eq!(*gap, scrubbed);
        previous_id = gap.id;
        previous_end = gap.source.span().end_byte;
    }
    let lowered = lower_effect_chain_ir(&ir);
    assert!(matches!(
        lowered.effect.as_ref(),
        Effect::SearchLibrary { reveal: true, .. }
    ));
    let mut shuffles = 0;
    let _ = crate::types::ability_visit::visit_ability_def(&lowered, &mut |effect| {
        assert!(
            !matches!(effect, Effect::ChangeZone { .. }),
            "neither refused destination may execute, even in an else/intrinsic: {effect:?}"
        );
        shuffles += usize::from(matches!(effect, Effect::Shuffle { .. }));
        std::ops::ControlFlow::Continue(())
    });
    assert_eq!(shuffles, 1);
}

/// SHAPE: neither an older represented condition nor a real optional-may head
/// owns the refused search's alternative. These compositions are API controls.
///
/// Synthetic composition of Selfie Preservation with an earlier condition or Browbeat’s
/// optional-damage clause.
#[test]
fn refused_search_otherwise_cannot_bind_an_older_represented_condition() {
    for head in [
        "If you control a creature, you gain 1 life.",
        "Any player may have Browbeat deal 5 damage to them.",
    ] {
        let text = format!("{head} {REFUSED_ART_SEARCH}");
        // Follow the real Browbeat document normalization before inspecting IR.
        let normalized = normalize_card_name_refs(&text, "Browbeat");
        let ir = parse_effect_chain_ir(
            &normalized,
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        let first = &ir.clauses[0];
        if head == "If you control a creature, you gain 1 life." {
            assert!(first.condition.is_some());
            assert!(matches!(first.parsed.effect, Effect::GainLife { .. }));
        } else {
            assert_eq!(
                first.opponent_may_scope,
                Some(crate::types::ability::OpponentMayScope::AnyPlayer)
            );
            assert!(matches!(first.parsed.effect, Effect::DealDamage { .. }));
        }
        let (search_index, search) = ir
            .clauses
            .iter()
            .enumerate()
            .find(|(_, clause)| matches!(clause.parsed.effect, Effect::SearchLibrary { .. }))
            .expect("the appended search has its own raw producer");
        assert!(matches!(
            search.parsed.effect,
            Effect::SearchLibrary { reveal: false, .. }
        ));
        assert!(matches!(
            search.disposition,
            ClauseDisposition::Emit {
                intrinsic: None,
                followup: None
            }
        ));
        assert!(search.parsed.sub_ability.is_none());
        assert_eq!(
            search.source.fragment(),
            Some("Search your library for a basic land card")
        );
        assert_eq!(search.boundary, Some(ClauseBoundary::Comma));
        let reveal = &ir.clauses[search_index + 1];
        assert_eq!(reveal.source.fragment(), Some("reveal it"));
        assert_eq!(reveal.boundary, Some(ClauseBoundary::Sentence));
        assert!(matches!(
            reveal.disposition,
            ClauseDisposition::Continue {
                continuation: Some(ContinuationAst::SearchRevealResult)
            }
        ));
        assert!(reveal.condition.is_none() && reveal.parsed.condition.is_none());
        assert!(!reveal.is_optional && !reveal.parsed.optional);
        assert!(reveal.opponent_may_scope.is_none() && reveal.player_scope.is_none());
        assert!(search.source.span().end_byte < reveal.source.span().start_byte);
        for clause in [search, reveal] {
            assert_eq!(
                clause.source.span().precision,
                crate::parser::oracle_ir::doc::SpanPrecision::ChainRelative
            );
            assert_eq!(
                Some(&normalized[clause.source.span().start_byte..clause.source.span().end_byte]),
                clause.source.fragment()
            );
        }
        let gaps: Vec<_> = ir.clauses.iter().filter(|clause| matches!(&clause.parsed.effect, Effect::Unimplemented { name, .. } if name == "search_result_condition")).collect();
        assert_eq!(gaps.len(), 2);
        assert!(
            first.id < search.id
                && search.id < reveal.id
                && reveal.id < gaps[0].id
                && gaps[0].id < gaps[1].id
        );
        let refused_fragments = [REFUSED_ART_GUARD, "Otherwise, put it into your hand"];
        let mut previous_end = reveal.source.span().end_byte;
        for (gap, fragment) in gaps.iter().zip(refused_fragments) {
            assert!(previous_end < gap.source.span().start_byte);
            assert_eq!(gap.source.fragment(), Some(fragment));
            assert_eq!(
                &normalized[gap.source.span().start_byte..gap.source.span().end_byte],
                fragment
            );
            assert_eq!(
                gap.source.span().precision,
                crate::parser::oracle_ir::doc::SpanPrecision::ChainRelative
            );
            assert_eq!(gap.boundary, Some(ClauseBoundary::Sentence));
            assert_eq!(
                gap.parsed,
                parsed_clause(Effect::unimplemented("search_result_condition", fragment))
            );
            let mut scrubbed = (*gap).clone();
            scrubbed.replace_with_gap("search_result_condition");
            assert_eq!(**gap, scrubbed);
            previous_end = gap.source.span().end_byte;
        }
        let lowered = lower_effect_chain_ir(&ir);
        let parsed = parse_card(&text, "Browbeat", &[], &["Sorcery"]);
        assert_eq!(parsed.abilities.len(), 1);
        for root in [&lowered, &parsed.abilities[0]] {
            assert!(
                root.else_ability.is_none(),
                "the earlier head must not acquire the refused Hand body: {head}"
            );
            assert_eq!(root.condition, first.condition);
            if head == "If you control a creature, you gain 1 life." {
                assert!(matches!(root.effect.as_ref(), Effect::GainLife { .. }));
            } else {
                assert!(root.optional);
                assert_eq!(root.optional_for, first.opponent_may_scope);
                assert!(matches!(root.effect.as_ref(), Effect::DealDamage { .. }));
            }
            let mut searches = 0;
            let mut shuffles = 0;
            let mut descriptions = Vec::new();
            let _ = crate::types::ability_visit::visit_ability_def(root, &mut |effect| {
                assert!(!matches!(effect, Effect::ChangeZone { .. }));
                if let Effect::SearchLibrary { reveal, .. } = effect {
                    assert!(*reveal);
                    searches += 1;
                }
                shuffles += usize::from(matches!(effect, Effect::Shuffle { .. }));
                if let Some(description) = effect.unimplemented_description() {
                    descriptions.push(description.to_string());
                }
                std::ops::ControlFlow::Continue(())
            });
            assert_eq!((searches, shuffles), (1, 1), "{head}");
            assert_eq!(descriptions.as_slice(), refused_fragments, "{head}");
        }
    }
}

/// SHAPE: identical fragments retain their own monotonically located source
/// occurrences; independent activity after both pairs remains executable.
///
/// Synthetic repetition of Selfie Preservation. Double Play has two printed searches in
/// separate clauses.
#[test]
fn refused_search_pairs_keep_separate_source_ownership() {
    let text = format!("{REFUSED_ART_SEARCH} {REFUSED_ART_SEARCH} You gain 3 life.");
    let ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ParseContext::default());
    let gaps: Vec<_> = ir.clauses.iter().filter(|clause| matches!(&clause.parsed.effect, Effect::Unimplemented { name, .. } if name == "search_result_condition")).collect();
    assert_eq!(gaps.len(), 4);
    for (index, gap) in gaps.iter().enumerate() {
        let fragment = if index % 2 == 0 {
            REFUSED_ART_GUARD
        } else {
            "Otherwise, put it into your hand"
        };
        assert_eq!(gap.source.fragment(), Some(fragment));
        assert_eq!(
            &text[gap.source.span().start_byte..gap.source.span().end_byte],
            fragment
        );
        assert_eq!(
            gap.source.span().precision,
            crate::parser::oracle_ir::doc::SpanPrecision::ChainRelative
        );
        assert_eq!(gap.boundary, Some(ClauseBoundary::Sentence));
        let mut scrubbed = (*gap).clone();
        scrubbed.replace_with_gap("search_result_condition");
        assert_eq!(**gap, scrubbed);
        if let Some(previous) = index.checked_sub(1).map(|previous| gaps[previous]) {
            assert!(previous.id < gap.id);
            assert!(previous.source.span().end_byte < gap.source.span().start_byte);
        }
    }
    let lowered = lower_effect_chain_ir(&ir);
    let mut counts = [0; 3];
    let _ = crate::types::ability_visit::visit_ability_def(&lowered, &mut |effect| {
        assert!(!matches!(effect, Effect::ChangeZone { .. }));
        counts[0] += usize::from(matches!(effect, Effect::SearchLibrary { reveal: true, .. }));
        counts[1] += usize::from(matches!(effect, Effect::Shuffle { .. }));
        counts[2] += usize::from(matches!(
            effect,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                ..
            }
        ));
        std::ops::ControlFlow::Continue(())
    });
    assert_eq!(counts, [2, 2, 1]);
}

/// SHAPE: the refusal is source-local in either order; the represented
/// neighbor keeps its complete battlefield/hand branch and shuffle.
///
/// Synthetic composition of Selfie Preservation and Stoic Farmer’s printed enters-trigger body.
#[test]
fn refused_search_pair_preserves_a_represented_neighbor() {
    for (first, second) in [
        (REFUSED_ART_SEARCH, REPRESENTED_FARMER_SEARCH),
        (REPRESENTED_FARMER_SEARCH, REFUSED_ART_SEARCH),
    ] {
        let text = format!("{first} {second}");
        let ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ParseContext::default());
        let refused_first = first == REFUSED_ART_SEARCH;
        let searches: Vec<_> = ir
            .clauses
            .iter()
            .enumerate()
            .filter(|(_, clause)| matches!(clause.parsed.effect, Effect::SearchLibrary { .. }))
            .collect();
        assert_eq!(searches.len(), 2);
        let (art_search, farmer_search) = if refused_first {
            (searches[0], searches[1])
        } else {
            (searches[1], searches[0])
        };
        let art_filter =
            TargetFilter::Typed(
                TypedFilter::land().properties(vec![FilterProp::HasSupertype {
                    value: Supertype::Basic,
                }]),
            );
        let farmer_filter = TargetFilter::Typed(
            TypedFilter::land()
                .subtype("Plains".to_string())
                .properties(vec![FilterProp::HasSupertype {
                    value: Supertype::Basic,
                }]),
        );
        for ((index, producer), fragment, expected_filter) in [
            (
                art_search,
                "Search your library for a basic land card",
                &art_filter,
            ),
            (
                farmer_search,
                "Search your library for a basic Plains card",
                &farmer_filter,
            ),
        ] {
            assert_eq!(producer.source.fragment(), Some(fragment));
            assert_eq!(producer.boundary, Some(ClauseBoundary::Comma));
            assert!(matches!(
                &producer.parsed.effect,
                Effect::SearchLibrary { filter, reveal: false, .. } if filter == expected_filter
            ));
            assert!(matches!(
                producer.disposition,
                ClauseDisposition::Emit {
                    intrinsic: None,
                    followup: None
                }
            ));
            assert!(producer.parsed.sub_ability.is_none());
            let reveal = &ir.clauses[index + 1];
            assert!(producer.id < reveal.id);
            assert_eq!(reveal.source.fragment(), Some("reveal it"));
            assert_eq!(reveal.boundary, Some(ClauseBoundary::Sentence));
            assert!(matches!(
                reveal.disposition,
                ClauseDisposition::Continue {
                    continuation: Some(ContinuationAst::SearchRevealResult)
                }
            ));
            assert!(reveal.condition.is_none() && reveal.parsed.condition.is_none());
            assert!(!reveal.is_optional && !reveal.parsed.optional);
            assert!(reveal.opponent_may_scope.is_none() && reveal.player_scope.is_none());
            assert!(producer.source.span().end_byte < reveal.source.span().start_byte);
            for clause in [producer, reveal] {
                assert_eq!(
                    clause.source.span().precision,
                    crate::parser::oracle_ir::doc::SpanPrecision::ChainRelative
                );
                assert_eq!(
                    Some(&text[clause.source.span().start_byte..clause.source.span().end_byte]),
                    clause.source.fragment()
                );
            }
        }
        let gaps: Vec<_> = ir.clauses.iter().filter(|clause| matches!(&clause.parsed.effect, Effect::Unimplemented { name, .. } if name == "search_result_condition")).collect();
        assert_eq!(gaps.len(), 2);
        let mut previous_id = ir.clauses[art_search.0 + 1].id;
        let mut previous_end = ir.clauses[art_search.0 + 1].source.span().end_byte;
        for (gap, fragment) in gaps
            .iter()
            .zip([REFUSED_ART_GUARD, "Otherwise, put it into your hand"])
        {
            assert!(previous_id < gap.id);
            assert!(previous_end < gap.source.span().start_byte);
            assert_eq!(gap.source.fragment(), Some(fragment));
            assert_eq!(
                &text[gap.source.span().start_byte..gap.source.span().end_byte],
                fragment
            );
            assert_eq!(
                gap.source.span().precision,
                crate::parser::oracle_ir::doc::SpanPrecision::ChainRelative
            );
            assert_eq!(gap.boundary, Some(ClauseBoundary::Sentence));
            assert_eq!(
                gap.parsed,
                parsed_clause(Effect::unimplemented("search_result_condition", fragment))
            );
            let mut scrubbed = (*gap).clone();
            scrubbed.replace_with_gap("search_result_condition");
            assert_eq!(**gap, scrubbed);
            previous_id = gap.id;
            previous_end = gap.source.span().end_byte;
        }
        let represented = ir.clauses.iter().find(|clause| clause.source.fragment() == Some("If an opponent controls more lands than you, put it onto the battlefield tapped")).unwrap();
        assert_eq!(
            represented.condition,
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::PlayerCount {
                        filter: PlayerFilter::ControlsCount {
                            relation: PlayerRelation::Opponent,
                            filter: TargetFilter::Typed(TypedFilter::land()),
                            comparator: Comparator::GT,
                            count: Box::new(QuantityExpr::Ref {
                                qty: QuantityRef::ObjectCount {
                                    filter: TargetFilter::Typed(
                                        TypedFilter::land()
                                            .controller(ControllerRef::You)
                                            .properties(vec![FilterProp::InZone {
                                                zone: Zone::Battlefield,
                                            }]),
                                    ),
                                },
                            }),
                        },
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            })
        );
        assert!(matches!(
            represented.parsed.effect,
            Effect::ChangeZone {
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                ..
            }
        ));
        let alternative = ir
            .clauses
            .iter()
            .find(|clause| {
                clause.source.fragment() == Some("Otherwise, put it into your hand")
                    && matches!(
                        clause.disposition,
                        ClauseDisposition::BranchOtherwise {
                            kind: OtherwiseKind::Bound,
                            ..
                        }
                    )
            })
            .expect("Farmer's own Otherwise source clause");
        assert!(farmer_search.1.id < represented.id && represented.id < alternative.id);
        assert!(matches!(
            &alternative.disposition,
            ClauseDisposition::BranchOtherwise { else_def, kind: OtherwiseKind::Bound }
                if else_def.condition.is_none()
                    && matches!(else_def.effect.as_ref(), Effect::ChangeZone {
                        origin: None,
                        destination: Zone::Hand,
                        target: TargetFilter::ParentTarget,
                        ..
                    })
        ));
        assert!(gaps
            .iter()
            .all(|gap| gap.id != represented.id && gap.id != alternative.id));
        let shuffles: Vec<_> = ir
            .clauses
            .iter()
            .filter(|clause| matches!(clause.parsed.effect, Effect::Shuffle { .. }))
            .collect();
        assert_eq!(shuffles.len(), 2);
        for shuffle in &shuffles {
            assert_eq!(shuffle.source.fragment(), Some("shuffle"));
            assert_eq!(shuffle.boundary, Some(ClauseBoundary::Sentence));
        }
        if refused_first {
            assert!(gaps[1].id < shuffles[0].id && shuffles[0].id < farmer_search.1.id);
            assert!(alternative.id < shuffles[1].id);
        } else {
            assert!(alternative.id < shuffles[0].id && shuffles[0].id < art_search.1.id);
            assert!(gaps[1].id < shuffles[1].id);
        }
        let lowered = lower_effect_chain_ir(&ir);
        let spine = chain_effects(&lowered);
        assert_eq!(spine.len(), 7, "source order: {first}");
        let (
            art_index,
            farmer_index,
            guard_index,
            otherwise_index,
            art_shuffle,
            put_index,
            farmer_shuffle,
        ) = if refused_first {
            (0, 4, 1, 2, 3, 5, 6)
        } else {
            (3, 0, 4, 5, 6, 1, 2)
        };
        for (index, expected_filter) in [(art_index, &art_filter), (farmer_index, &farmer_filter)] {
            assert!(matches!(
                spine[index],
                Effect::SearchLibrary { filter, reveal: true, .. } if filter == expected_filter
            ));
        }
        assert_eq!(spine[guard_index], &gaps[0].parsed.effect);
        assert_eq!(spine[otherwise_index], &gaps[1].parsed.effect);
        assert_eq!(spine[put_index], &represented.parsed.effect);
        let (art_source_shuffle, farmer_source_shuffle) = if refused_first {
            (shuffles[0], shuffles[1])
        } else {
            (shuffles[1], shuffles[0])
        };
        assert_eq!(spine[art_shuffle], &art_source_shuffle.parsed.effect);
        assert_eq!(spine[farmer_shuffle], &farmer_source_shuffle.parsed.effect);
        let nodes: Vec<_> =
            std::iter::successors(Some(&lowered), |node| node.sub_ability.as_deref()).collect();
        let battlefield = nodes[put_index];
        assert_eq!(battlefield.condition, represented.condition);
        let hand = battlefield
            .else_ability
            .as_deref()
            .expect("represented Hand else");
        assert!(hand.condition.is_none());
        assert!(matches!(
            hand.effect.as_ref(),
            Effect::ChangeZone {
                origin: None,
                destination: Zone::Hand,
                target: TargetFilter::ParentTarget,
                ..
            }
        ));
        for (index, node) in nodes.iter().enumerate() {
            assert_eq!(node.else_ability.is_some(), index == put_index);
        }
        assert_eq!(
            nodes[art_shuffle].sub_link,
            SubAbilityLink::SequentialSibling
        );
        let then_suffix = battlefield
            .sub_ability
            .as_deref()
            .expect("then's independent tail");
        let else_suffix = hand
            .sub_ability
            .as_deref()
            .expect("else's independent tail");
        assert_eq!(then_suffix.sub_link, SubAbilityLink::SequentialSibling);
        assert_eq!(else_suffix.sub_link, SubAbilityLink::SequentialSibling);
        assert_eq!(
            then_suffix, else_suffix,
            "both outcomes keep the complete same tail"
        );
        let suffix = chain_effects(then_suffix);
        assert_eq!(suffix.as_slice(), &spine[farmer_shuffle..]);
        assert_eq!(suffix.len(), if refused_first { 1 } else { 5 });
        let mut movements = [0; 2];
        let _ = crate::types::ability_visit::visit_ability_def(&lowered, &mut |effect| {
            if matches!(effect, Effect::ChangeZone { .. }) {
                if effect == battlefield.effect.as_ref() {
                    movements[0] += 1;
                } else {
                    assert_eq!(effect, hand.effect.as_ref(), "no refused or extra movement");
                    movements[1] += 1;
                }
            }
            std::ops::ControlFlow::Continue(())
        });
        assert_eq!(movements, [1, 1]);
    }
}

/// SHAPE only: both emitting and consume-only chunks expire the prospective
/// owner. This does not claim arbitrary standalone Otherwise/repeat semantics.
///
/// Synthetic insertions in Selfie Preservation. Claim Jumper is the closest printed search with
/// a repeat instruction.
#[test]
fn refused_search_pair_expires_at_the_next_source_chunk() {
    let head = REFUSED_ART_SEARCH.split_once(" Otherwise").unwrap().0;
    for intervening in [
        "You gain 3 life.",
        "Repeat this process.",
        "Choose a player.",
        "Target player gains 0 life.",
    ] {
        let text = format!("{head} {intervening} Otherwise, put it into your hand. Then shuffle.");
        let mut ctx = ParseContext::default();
        let ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ctx);
        let gaps: Vec<_> = ir.clauses.iter().filter(|clause| matches!(&clause.parsed.effect, Effect::Unimplemented { name, .. } if name == "search_result_condition")).collect();
        assert_eq!(gaps.len(), 1);
        let alternative = ir
            .clauses
            .iter()
            .find(|clause| clause.source.fragment() == Some("Otherwise, put it into your hand"))
            .unwrap();
        assert!(
            matches!(&alternative.disposition, ClauseDisposition::BranchOtherwise { else_def, .. } if matches!(else_def.effect.as_ref(), Effect::ChangeZone { destination: Zone::Hand, .. }))
        );
        assert!(gaps[0].id < alternative.id);
        match intervening {
            "Repeat this process." => {
                // The bare directive is the structural `Bare` outcome; as a
                // standalone sentence it still emits no clause here.
                assert!(matches!(
                    try_parse_repeat_process_directive(
                        "Repeat this process.",
                        &mut ParseContext::default()
                    ),
                    Some(RepeatProcessOutcome::Bare)
                ));
                assert_eq!(
                    alternative.id.0,
                    gaps[0].id.0 + 1,
                    "the repeat chunk emits no clause but still consumes the prospective owner"
                );
                assert!(ir.repeat_until.is_none());
            }
            "Choose a player." => {
                let declaration = ir
                    .clauses
                    .iter()
                    .find(|clause| clause.source.fragment() == Some("Choose a player"))
                    .unwrap();
                assert!(matches!(
                    declaration.parsed.effect,
                    Effect::Choose {
                        choice_type: ChoiceType::Player { .. },
                        ..
                    }
                ));
                assert!(gaps[0].id < declaration.id && declaration.id < alternative.id);
            }
            "Target player gains 0 life." => {
                let declaration = ir
                    .clauses
                    .iter()
                    .find(|clause| clause.source.fragment() == Some("Target player gains 0 life"))
                    .unwrap();
                assert!(declaration.declared_player_group.is_some());
                assert!(matches!(
                    declaration.parsed.effect,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 0 },
                        ..
                    }
                ));
                assert!(gaps[0].id < declaration.id && declaration.id < alternative.id);
            }
            _ => {
                assert!(ir.clauses.iter().any(|clause| matches!(
                    clause.parsed.effect,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 3 },
                        ..
                    }
                )));
            }
        }
        let lowered = lower_effect_chain_ir(&ir);
        let mut hand = false;
        let mut search = false;
        let mut shuffle = false;
        let _ = crate::types::ability_visit::visit_ability_def(&lowered, &mut |effect| {
            hand |= matches!(
                effect,
                Effect::ChangeZone {
                    destination: Zone::Hand,
                    ..
                }
            );
            search |= matches!(effect, Effect::SearchLibrary { reveal: true, .. });
            shuffle |= matches!(effect, Effect::Shuffle { .. });
            std::ops::ControlFlow::Continue(())
        });
        assert!(hand && search && shuffle);
    }
    for (text, expected_gaps) in [
        (format!("{head} Then shuffle. If you control a creature, you gain 1 life. Otherwise, draw a card."), 1),
        (format!("{REFUSED_ART_SEARCH} You gain 3 life. Otherwise, draw a card."), 2),
    ] {
        let ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ParseContext::default());
        assert_eq!(ir.clauses.iter().filter(|clause| matches!(&clause.parsed.effect, Effect::Unimplemented { name, .. } if name == "search_result_condition")).count(), expected_gaps);
        let alternative = ir.clauses.iter().find(|clause| clause.source.fragment() == Some("Otherwise, draw a card")).unwrap();
        assert!(matches!(&alternative.disposition, ClauseDisposition::BranchOtherwise { else_def, .. } if matches!(else_def.effect.as_ref(), Effect::Draw { .. })));
        assert!(ir.clauses.iter().any(|clause| matches!(clause.parsed.effect, Effect::Shuffle { .. })));
        if expected_gaps == 1 {
            let represented = ir.clauses.iter().find(|clause| matches!(clause.parsed.effect, Effect::GainLife { .. })).unwrap();
            assert!(represented.condition.is_some());
            let lowered = lower_effect_chain_ir(&ir);
            let gain = chain_effects(&lowered);
            assert!(gain.iter().any(|effect| matches!(effect, Effect::GainLife { .. })));
            let mut draw = false;
            let _ = crate::types::ability_visit::visit_ability_def(&lowered, &mut |effect| {
                draw |= matches!(effect, Effect::Draw { .. });
                std::ops::ControlFlow::Continue(())
            });
            assert!(draw);
        }
    }
}

/// SHAPE only: every spelling is recognized by the SAME connector grammar.
/// This does not extend conditional-default suppression or claim alias support.
///
/// Selfie Preservation supplies the printed Otherwise clause. The standalone sentence and other
/// connector forms are synthetic here. Browbeat prints the “If no one does” form.
#[test]
fn refused_search_pair_uses_the_shared_connector_grammar() {
    let unmatched = parse_effect_chain_ir(
        "Otherwise, put it into your hand.",
        AbilityKind::Spell,
        &mut ParseContext::default(),
    );
    assert_eq!(unmatched.clauses.len(), 1);
    assert!(
        matches!(
            &unmatched.clauses[0].disposition,
            ClauseDisposition::BranchOtherwise {
                kind: OtherwiseKind::Fallback,
                else_def
            } if matches!(else_def.effect.as_ref(), Effect::ChangeZone { destination: Zone::Hand, .. })
        ),
        "an absent owner and an empty builder must never authorize a C7 gap"
    );
    for connector in [
        "Otherwise, ",
        "Otherwise ",
        "If not, ",
        "If no player does, ",
        "If no one does, ",
    ] {
        let fragment = format!("{connector}put that card into your hand");
        let text = REFUSED_ART_SEARCH.replace("Otherwise, put it into your hand", &fragment);
        let ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ParseContext::default());
        let guard = ir
            .clauses
            .iter()
            .find(|clause| clause.source.fragment() == Some(REFUSED_ART_GUARD))
            .unwrap();
        assert!(
            matches!(&guard.parsed.effect, Effect::Unimplemented { name, .. } if name == "search_result_condition")
        );
        let alternative = ir
            .clauses
            .iter()
            .find(|clause| clause.source.fragment() == Some(fragment.as_str()))
            .unwrap();
        assert!(guard.id < alternative.id);
        assert_eq!(alternative.id.0, guard.id.0 + 1);
        assert_eq!(
            &text[alternative.source.span().start_byte..alternative.source.span().end_byte],
            fragment
        );
        assert_eq!(
            alternative.source.span().precision,
            crate::parser::oracle_ir::doc::SpanPrecision::ChainRelative
        );
        assert_eq!(alternative.boundary, Some(ClauseBoundary::Sentence));
        assert!(matches!(
            alternative.disposition,
            ClauseDisposition::Emit {
                intrinsic: None,
                followup: None
            }
        ));
        assert_eq!(
            alternative.parsed,
            parsed_clause(Effect::unimplemented("search_result_condition", &fragment))
        );
        let mut scrubbed = alternative.clone();
        scrubbed.replace_with_gap("search_result_condition");
        assert_eq!(*alternative, scrubbed);
        let lowered = lower_effect_chain_ir(&ir);
        let mut search = false;
        let mut shuffle = false;
        let _ = crate::types::ability_visit::visit_ability_def(&lowered, &mut |effect| {
            search |= matches!(effect, Effect::SearchLibrary { reveal: true, .. });
            shuffle |= matches!(effect, Effect::Shuffle { .. });
            std::ops::ControlFlow::Continue(())
        });
        assert!(search && shuffle);
    }
}

/// SHAPE: source adjacency and the explicit Hand-fold relation are the only
/// antecedents. These synthetic controls supplement the printed runtime rows.
///
/// Synthetic IR controls based on Selfie Preservation’s search and reveal, Gifts Ungiven’s
/// search and choice, and Analyze the Pollen’s alternate search.
#[test]
fn search_result_guard_source_relation_refuses_intervening_or_guarded_authority() {
    fn search() -> ParsedEffectClause {
        parsed_clause(
            serde_json::from_value(
                serde_json::json!({ "type": "SearchLibrary", "filter": { "type": "Any" } }),
            )
            .unwrap(),
        )
    }
    let ctx = ParseContext::default();
    let emit = || ClauseDisposition::Emit {
        followup: None,
        intrinsic: None,
    };
    let mut builder = ClauseIrBuilder::new(
        "Search your library for a basic land card. Reveal it. You gain 1 life.",
    );
    builder
        .clause(
            "Search your library for a basic land card",
            search(),
            Some(ClauseBoundary::Sentence),
            emit(),
        )
        .push();
    let owner = builder.clauses()[0].id;
    assert_eq!(
        adjacent_search_result_owners(builder.clauses(), &ctx, None),
        Some(vec![owner])
    );
    builder
        .clause(
            "Reveal it",
            parsed_clause(Effect::Reveal {
                target: TargetFilter::ParentTarget,
            }),
            Some(ClauseBoundary::Sentence),
            ClauseDisposition::Continue {
                continuation: Some(ContinuationAst::SearchRevealResult),
            },
        )
        .push();
    assert_eq!(
        adjacent_search_result_owners(builder.clauses(), &ctx, None),
        Some(vec![owner])
    );
    for mutate in [
        |clause: &mut ClauseIr| {
            clause.condition = Some(AbilityCondition::effect_performed());
        },
        |clause: &mut ClauseIr| {
            clause.is_optional = true;
        },
        |clause: &mut ClauseIr| {
            clause.player_scope = Some(PlayerFilter::All);
        },
        |clause: &mut ClauseIr| {
            clause.delayed_condition = Some(
                crate::types::ability::DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
            );
        },
        |clause: &mut ClauseIr| {
            clause.disposition = ClauseDisposition::Emit {
                followup: None,
                intrinsic: None,
            };
        },
    ] {
        let mut clauses = builder.clauses().to_vec();
        mutate(clauses.last_mut().unwrap());
        assert!(adjacent_search_result_owners(&clauses, &ctx, None).is_none());
    }
    builder
        .clause(
            "You gain 1 life",
            parsed_clause(Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            }),
            Some(ClauseBoundary::Sentence),
            emit(),
        )
        .push();
    assert!(adjacent_search_result_owners(builder.clauses(), &ctx, None).is_none());
    let guard = "If you reveal a card named Hammer of Nazahn this way, put target artifact onto the battlefield";
    assert!(unsupported_search_result_guard(guard, &builder.clauses()[..1], &ctx).is_none());
    assert!(
        unsupported_search_result_guard(
            "If you control a land named Wastes, put it onto the battlefield",
            &builder.clauses()[..1],
            &ctx
        )
        .is_none(),
        "a represented condition must never become a guard gap"
    );

    let mut guarded_producer = builder.clauses()[..1].to_vec();
    guarded_producer[0].condition = Some(AbilityCondition::effect_performed());
    assert!(adjacent_search_result_owners(&guarded_producer, &ctx, None).is_none());
    let mut competing = ClauseIrBuilder::new("Search. Choose a card.");
    competing
        .clause("Search", search(), Some(ClauseBoundary::Sentence), emit())
        .push();
    competing
        .clause(
            "Choose a card",
            parsed_clause(
                serde_json::from_value(serde_json::json!({"type":"ChooseFromZone", "zone":"Hand"}))
                    .unwrap(),
            ),
            Some(ClauseBoundary::Sentence),
            emit(),
        )
        .push();
    assert!(
        adjacent_search_result_owners(competing.clauses(), &ctx, None).is_none(),
        "a different producer cannot borrow the earlier search"
    );

    let mut folded = ClauseIrBuilder::new("Search. Instead search.");
    let hand = || {
        Some(ContinuationAst::SearchDestination {
            destination: Zone::Hand,
            enter_tapped: false,
            enters_under: Default::default(),
            reveal: false,
            attach_host: None,
            actor: Default::default(),
            entry_counters: Vec::new(),
        })
    };
    folded
        .clause(
            "Search",
            search(),
            Some(ClauseBoundary::Sentence),
            ClauseDisposition::Emit {
                followup: None,
                intrinsic: hand(),
            },
        )
        .push();
    folded
        .clause(
            "Instead search",
            search(),
            Some(ClauseBoundary::Sentence),
            ClauseDisposition::FoldSearchIntoElse { intrinsic: hand() },
        )
        .push();
    let ids = folded
        .clauses()
        .iter()
        .rev()
        .map(|clause| clause.id)
        .collect::<Vec<_>>();
    assert_eq!(
        adjacent_search_result_owners(folded.clauses(), &ctx, None),
        Some(ids)
    );
    if let ClauseDisposition::Emit {
        intrinsic: Some(ContinuationAst::SearchDestination { destination, .. }),
        ..
    } = &mut folded.clauses_mut()[0].disposition
    {
        *destination = Zone::Battlefield;
    }
    assert!(
        adjacent_search_result_owners(folded.clauses(), &ctx, None).is_none(),
        "a competing destination cannot masquerade as the explicit Hand base"
    );
}

/// SHAPE: each selected mode owns its own source chain; a search in one mode
/// cannot supply a rejected guard's operand in another mode.
///
/// Synthetic modes based on Nazahn, Revered Bladesmith and Selfie Preservation. Archdruid’s
/// Charm has the closest printed modal search and Otherwise.
#[test]
fn search_result_guard_does_not_cross_a_mode_boundary() {
    let parsed = parse_card("Choose one —\n• Search your library for an Equipment card and reveal it.\n• If you reveal a card named Hammer of Nazahn this way, put it onto the battlefield.", "Mode boundary fixture", &[], &["Sorcery"]);
    assert_eq!(parsed.modal.as_ref().expect("modal spell").mode_count, 2);
    let modes = &parsed.abilities;
    assert_eq!(modes.len(), 2);
    assert!(chain_effects(&modes[0])
        .iter()
        .any(|effect| matches!(effect, Effect::SearchLibrary { .. })));
    assert!(matches!(
        chain_effects(&modes[1]).as_slice(),
        [Effect::Unimplemented { name, .. }] if name == "reveal_outcome_unbound"
    ));
    assert!(!chain_effects(&modes[1]).iter().any(|effect| matches!(effect, Effect::Unimplemented { name, .. } if name == "search_result_condition")));

    let text = format!("Choose one —\n• {REFUSED_ART_SEARCH}\n• If you control a creature, you gain 1 life. Otherwise, draw a card.");
    let parsed = parse_card(&text, "Mode pair boundary fixture", &[], &["Sorcery"]);
    assert_eq!(
        parsed
            .modal
            .as_ref()
            .expect("real modal metadata")
            .mode_count,
        2
    );
    assert_eq!(parsed.abilities.len(), 2);
    let mut first_counts = [0; 3];
    let _ = crate::types::ability_visit::visit_ability_def(&parsed.abilities[0], &mut |effect| {
        first_counts[0] +=
            usize::from(matches!(effect, Effect::SearchLibrary { reveal: true, .. }));
        first_counts[1] += usize::from(
            matches!(effect, Effect::Unimplemented { name, .. } if name == "search_result_condition"),
        );
        first_counts[2] += usize::from(matches!(effect, Effect::Shuffle { .. }));
        assert!(!matches!(effect, Effect::ChangeZone { .. }));
        std::ops::ControlFlow::Continue(())
    });
    assert_eq!(first_counts, [1, 2, 1]);
    let represented = &parsed.abilities[1];
    assert!(represented.condition.is_some());
    assert!(matches!(
        represented.effect.as_ref(),
        Effect::GainLife { .. }
    ));
    assert!(matches!(
        represented
            .else_ability
            .as_deref()
            .expect("second mode Draw else")
            .effect
            .as_ref(),
        Effect::Draw { .. }
    ));
}

/// SHAPE: the prospective source owner is local to one chain call, even when
/// the caller deliberately reuses the parser's ordinary context.
///
/// Synthetic reuse of a parser context across calls, with Selfie Preservation as the closest
/// printed refused search.
#[test]
fn refused_search_pair_does_not_escape_its_parse_call() {
    for first in [
        REFUSED_ART_SEARCH,
        REFUSED_ART_SEARCH.split_once(" Otherwise").unwrap().0,
    ] {
        let mut ctx = ParseContext::default();
        let refused = parse_effect_chain_ir(first, AbilityKind::Spell, &mut ctx);
        assert!(refused.clauses.iter().any(|clause| matches!(&clause.parsed.effect, Effect::Unimplemented { name, .. } if name == "search_result_condition")));
        let separate = parse_effect_chain_ir(
            "If you control a creature, you gain 1 life. Otherwise, draw a card.",
            AbilityKind::Spell,
            &mut ctx,
        );
        assert!(separate.clauses[0].condition.is_some());
        assert!(matches!(
            separate.clauses[1].disposition,
            ClauseDisposition::BranchOtherwise {
                kind: OtherwiseKind::Bound,
                ..
            }
        ));
        let lowered = lower_effect_chain_ir(&separate);
        assert!(matches!(lowered.effect.as_ref(), Effect::GainLife { .. }));
        assert!(lowered.condition.is_some());
        assert!(matches!(
            lowered
                .else_ability
                .as_deref()
                .expect("new call Draw else")
                .effect
                .as_ref(),
            Effect::Draw { .. }
        ));
    }
}

/// SHAPE — CR 608.2c + CR 701.20a: search/reveal precedes the represented
/// conditional destination, its hand fallback, and the printed shuffle.
#[test]
fn conditional_search_pair_preserves_reveal_and_direct_destination() {
    for (name, oracle, types, trigger, tapped, optional) in [
        (
            "Guidelight Pathmaker",
            SEARCH_PATHMAKER,
            vec!["Artifact"],
            true,
            false,
            false,
        ),
        (
            "Stoic Farmer",
            SEARCH_FARMER,
            vec!["Creature"],
            true,
            true,
            false,
        ),
        (
            "Ruin in Their Wake",
            SEARCH_RUIN,
            vec!["Sorcery"],
            false,
            true,
            true,
        ),
    ] {
        let parsed = parse_card(oracle, name, &[], &types);
        let search = if trigger {
            assert_eq!(parsed.triggers.len(), 1);
            parsed.triggers[0]
                .execute
                .as_deref()
                .expect("real ETB body")
        } else {
            assert_eq!(parsed.abilities.len(), 1);
            &parsed.abilities[0]
        };
        assert!(
            matches!(
                search.effect.as_ref(),
                Effect::SearchLibrary { reveal: true, .. }
            ),
            "revealing search head: {search:?}"
        );
        assert!(
            !crate::parser::oracle::has_unimplemented(search),
            "all supported clauses are represented: {search:?}"
        );
        let destination = search
            .sub_ability
            .as_deref()
            .expect("direct conditional destination");
        if name == "Guidelight Pathmaker" {
            assert!(
                matches!(
                    destination.condition,
                    Some(AbilityCondition::QuantityCheck {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::ObjectManaValue {
                                scope: ObjectScope::Recipient
                            },
                        },
                        comparator: crate::types::ability::Comparator::LE,
                        rhs: QuantityExpr::Fixed { value: 2 },
                    })
                ),
                "selected-object MV condition: {destination:?}"
            );
        } else {
            assert!(
                matches!(
                    destination.condition,
                    Some(AbilityCondition::QuantityCheck { .. })
                ),
                "live board condition: {destination:?}"
            );
        }
        assert_eq!(destination.optional, optional);
        assert!(
            matches!(destination.effect.as_ref(), Effect::ChangeZone {
            origin: None, destination: Zone::Battlefield, target: TargetFilter::ParentTarget, enter_tapped, ..
        } if *enter_tapped == if tapped { crate::types::zones::EtbTapState::Tapped } else { crate::types::zones::EtbTapState::Unspecified }),
            "no unconditional default or orphan reveal: {destination:?}"
        );
        let fallback = destination.else_ability.as_deref().expect("hand fallback");
        assert!(
            matches!(
                fallback.effect.as_ref(),
                Effect::ChangeZone {
                    origin: None,
                    destination: Zone::Hand,
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "the same search result supplies the fallback: {fallback:?}"
        );
        assert!(matches!(
            destination
                .sub_ability
                .as_deref()
                .expect("printed shuffle tail")
                .effect
                .as_ref(),
            Effect::Shuffle { .. }
        ));
        assert_eq!(
            chain_effects(search).len(),
            3,
            "only search, conditional destination and shuffle: {search:?}"
        );
    }
}

/// SHAPE — CR 608.2c + CR 701.20a: an unrevealed search checks its selected
/// target; a revealing search retains the revealed-subject condition.
#[test]
fn unrevealed_search_type_gate_reads_selected_target() {
    let chest = parse_card(SEARCH_CHEST, "Treasure Chest", &[], &["Artifact"]);
    assert_eq!(chest.abilities.len(), 1);
    let Effect::RollDie {
        sides: 20, results, ..
    } = chest.abilities[0].effect.as_ref()
    else {
        panic!("complete activated die table: {chest:?}");
    };
    assert_eq!(results.len(), 4);
    let search = results
        .iter()
        .find(|branch| branch.min == 20 && branch.max == 20)
        .expect("printed result 20")
        .effect
        .as_ref();
    assert!(matches!(
        search.effect.as_ref(),
        Effect::SearchLibrary { reveal: false, .. }
    ));
    assert!(
        !crate::parser::oracle::has_unimplemented(search),
        "supported result 20: {search:?}"
    );
    let put = search
        .sub_ability
        .as_deref()
        .expect("conditional optional artifact put");
    assert_eq!(
        put.condition,
        Some(AbilityCondition::TargetMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
            use_lki: true,
            subject_slot: None,
            subject: ObjectScope::Target,
        })
    );
    assert!(put.optional);
    assert!(matches!(
        put.effect.as_ref(),
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            target: TargetFilter::ParentTarget,
            ..
        }
    ));
    assert!(matches!(
        put.else_ability
            .as_deref()
            .expect("declined/false hand fallback")
            .effect
            .as_ref(),
        Effect::ChangeZone {
            destination: Zone::Hand,
            target: TargetFilter::ParentTarget,
            ..
        }
    ));
    assert!(matches!(
        put.sub_ability.as_deref().expect("shuffle").effect.as_ref(),
        Effect::Shuffle { .. }
    ));

    let charm = parse_card(SEARCH_CHARM, "Archdruid's Charm", &[], &["Instant"]);
    assert_eq!(
        charm.modal.as_ref().expect("real modal spell").mode_count,
        3
    );
    assert_eq!(charm.abilities.len(), 3);
    let search = &charm.abilities[0];
    assert!(matches!(
        search.effect.as_ref(),
        Effect::SearchLibrary { reveal: true, .. }
    ));
    let destination = search.sub_ability.as_deref().expect("land gate");
    assert_eq!(
        destination.condition,
        Some(AbilityCondition::RevealedHasCardType {
            card_types: vec![CoreType::Land],
            additional_filter: None,
            subtype_filter: None
        })
    );
    assert!(matches!(
        destination.effect.as_ref(),
        Effect::ChangeZone { destination: Zone::Battlefield, enter_tapped, .. }
            if enter_tapped.is_tapped()
    ));
    assert!(matches!(
        destination
            .else_ability
            .as_deref()
            .expect("nonland to hand")
            .effect
            .as_ref(),
        Effect::ChangeZone {
            destination: Zone::Hand,
            ..
        }
    ));
    assert!(matches!(
        destination
            .sub_ability
            .as_deref()
            .expect("shuffle after either branch")
            .effect
            .as_ref(),
        Effect::Shuffle {
            target: TargetFilter::Controller
        }
    ));
}

/// SHAPE: delivered topology must not claim the charter-deferred art
/// condition or Auratouched Mage's remaining unsupported clauses.
#[test]
fn conditional_search_unsupported_clauses_remain_explicit_gaps() {
    for (name, oracle, types) in [
        ("Selfie Preservation", REFUSED_ART_SEARCH, vec!["Sorcery"]),
        ("Auratouched Mage", "When this creature enters, search your library for an Aura card that could enchant it. If this creature is still on the battlefield, put that Aura card onto the battlefield attached to it. Otherwise, reveal the Aura card and put it into your hand. Then shuffle.", vec!["Creature"]),
    ] {
        let parsed = parse_card(oracle, name, &[], &types);
        let roots: Vec<_> = parsed.abilities.iter().chain(parsed.triggers.iter().filter_map(|trigger| trigger.execute.as_deref())).collect();
        let mut search = false;
        let mut strict_fragments = Vec::new();
        let mut shuffles = 0;
        for root in roots {
            let _ = crate::types::ability_visit::visit_ability_def(root, &mut |effect| {
                search |= matches!(effect, Effect::SearchLibrary { .. });
                if name != "Auratouched Mage" {
                    assert!(!matches!(effect, Effect::ChangeZone { .. }), "the full refused pair has no executable destination: {name}: {effect:?}");
                    if let Effect::SearchLibrary { reveal, .. } = effect {
                        assert!(*reveal);
                    }
                } else {
                    // The separate intrinsic Battlefield/attachment path remains
                    // deferred; neither refused clause supplies Reveal or Hand delivery.
                    assert!(!matches!(effect, Effect::Reveal { .. } | Effect::ChangeZone { destination: Zone::Hand, .. }), "the refused Aura alternative has no executable reveal or Hand destination: {effect:?}");
                }
                shuffles += usize::from(matches!(effect, Effect::Shuffle { .. }));
                if matches!(effect, Effect::Unimplemented { name, .. } if name == "search_result_condition") {
                    strict_fragments.push(effect.unimplemented_description().expect("strict source fragment").to_string());
                }
                std::ops::ControlFlow::Continue(())
            });
        }
        assert!(search, "positive real search reach: {name}: {parsed:?}");
        assert_eq!(shuffles, 1);
        let expected_fragments = if name == "Selfie Preservation" {
            ["If there's a tree in its art, put it onto the battlefield tapped", "Otherwise, put it into your hand"]
        } else {
            ["If this creature is still on the battlefield, put that Aura card onto the battlefield attached to it", "Otherwise, reveal the Aura card and put it into your hand"]
        };
        assert_eq!(strict_fragments, expected_fragments.map(|fragment| normalize_card_name_refs(fragment, name)), "both complete refused source clauses retain their exact category and fragments: {name}: {parsed:?}");
    }
}

/// SHAPE (S1) — CR 608.2c + CR 701.20a + CR 701.23a: Nazahn's named reveal
/// guard reads the card its own search found and revealed. The guarded
/// Battlefield move and its Hand alternative both deliver that found card, and
/// the printed shuffle ends both branches.
#[test]
fn nazahn_named_reveal_guard_lowers_to_found_card_destinations() {
    const NAZAHN: &str = "When Nazahn enters, search your library for an Equipment card and reveal it. If you reveal a card named Hammer of Nazahn this way, put it onto the battlefield. Otherwise, put that card into your hand. Then shuffle.\nWhenever an equipped creature you control attacks, you may tap target creature defending player controls.";
    let parsed = parse_card(NAZAHN, "Nazahn, Revered Bladesmith", &[], &["Creature"]);
    assert!(
        parsed.parse_warnings.is_empty(),
        "{:?}",
        parsed.parse_warnings
    );
    assert_eq!(parsed.triggers.len(), 2);
    let trigger_bodies: Vec<_> = parsed
        .triggers
        .iter()
        .map(|trigger| {
            trigger
                .execute
                .as_deref()
                .expect("each Nazahn trigger has a body")
        })
        .collect();
    for root in parsed
        .abilities
        .iter()
        .chain(trigger_bodies.iter().copied())
    {
        assert!(
            !crate::parser::oracle::has_unimplemented(root),
            "every clause is represented: {root:?}"
        );
    }
    let search = trigger_bodies[0];
    assert!(
        matches!(
            search.effect.as_ref(),
            Effect::SearchLibrary { reveal: true, .. }
        ),
        "revealing search head: {search:?}"
    );
    let battlefield = search
        .sub_ability
        .as_deref()
        .expect("guarded found-card destination");
    assert!(
        matches!(
            &battlefield.condition,
            Some(AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(typed),
                subject_slot: None,
                subject: ObjectScope::Target,
                ..
            }) if typed.properties.iter().any(|prop| matches!(
                prop,
                FilterProp::Named { name } if name.eq_ignore_ascii_case("Hammer of Nazahn")
            ))
        ),
        "the guard tests the found card's name: {battlefield:?}"
    );
    assert!(!battlefield.optional, "the Battlefield put is mandatory");
    assert!(
        matches!(
            battlefield.effect.as_ref(),
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
                ..
            }
        ),
        "{battlefield:?}"
    );
    let hand = battlefield
        .else_ability
        .as_deref()
        .expect("Otherwise: the found card goes to hand");
    assert!(hand.condition.is_none());
    assert!(
        matches!(
            hand.effect.as_ref(),
            Effect::ChangeZone {
                destination: Zone::Hand,
                target: TargetFilter::ParentTarget,
                ..
            }
        ),
        "{hand:?}"
    );
    for branch in [battlefield, hand] {
        let shuffle = branch
            .sub_ability
            .as_deref()
            .expect("the printed shuffle ends each branch");
        assert!(matches!(
            shuffle.effect.as_ref(),
            Effect::Shuffle {
                target: TargetFilter::Controller
            }
        ));
        assert!(shuffle.sub_ability.is_none() && shuffle.else_ability.is_none());
    }
}

// -----------------------------------------------------------------------
// Group 1: Continuation patching
// -----------------------------------------------------------------------

#[test]
fn continuation_search_put_onto_battlefield_then_shuffle() {
    let def = parse_effect_chain(
        "search your library for a creature card, put it onto the battlefield, then shuffle",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("continuation_search_put_battlefield_shuffle", def);
}

#[test]
fn continuation_search_reveal_put_into_hand_then_shuffle() {
    let def = parse_effect_chain(
        "search your library for a card, reveal it, put it into your hand, then shuffle",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("continuation_search_reveal_hand_shuffle", def);
}

#[test]
fn continuation_search_conditional_destination_does_not_insert_default_put() {
    let def = parse_effect_chain(
            "Search your library for a creature or land card and reveal it. Put it onto the battlefield tapped if it's a land card. Otherwise, put it into your hand. Then shuffle.",
            AbilityKind::Spell,
        );

    match &*def.effect {
        Effect::SearchLibrary {
            reveal: true,
            split: None,
            ..
        } => {}
        other => panic!("expected revealed SearchLibrary without split, got {other:?}"),
    }

    let put_land = def
        .sub_ability
        .as_deref()
        .expect("search should chain directly to conditional destination");
    assert_eq!(
        put_land.condition,
        Some(AbilityCondition::RevealedHasCardType {
            card_types: vec![CoreType::Land],
            additional_filter: None,
            subtype_filter: None,
        })
    );
    match &*put_land.effect {
        Effect::ChangeZone {
            origin: None,
            destination: Zone::Battlefield,
            target: TargetFilter::ParentTarget,
            enter_tapped: crate::types::zones::EtbTapState::Tapped,
            ..
        } => {}
        other => panic!("expected conditional battlefield put, got {other:?}"),
    }

    let put_nonland = put_land
        .else_ability
        .as_deref()
        .expect("conditional destination should carry hand fallback");
    match &*put_nonland.effect {
        Effect::ChangeZone {
            origin: None,
            destination: Zone::Hand,
            target: TargetFilter::ParentTarget,
            ..
        } => {}
        other => panic!("expected hand fallback, got {other:?}"),
    }

    let shuffle = put_land
        .sub_ability
        .as_deref()
        .expect("conditional destination should chain into shuffle");
    assert!(matches!(&*shuffle.effect, Effect::Shuffle { .. }));
}

#[test]
fn continuation_search_exile_then_shuffle() {
    let def = parse_effect_chain(
        "search your library for a card, exile it face down, then shuffle",
        AbilityKind::Spell,
    );

    let Some(change_zone) = def.sub_ability.as_ref() else {
        panic!("search should chain into the exile destination");
    };
    assert!(
        change_zone.face_down_in_exile.is_face_down(),
        "face-down SearchLibrary exile must use the typed intent carrier"
    );
    match &*change_zone.effect {
        Effect::ChangeZone {
            origin: Some(Zone::Library),
            destination: Zone::Exile,
            target: TargetFilter::Any,
            face_down_profile: None,
            ..
        } => {}
        other => panic!("expected library-to-exile search destination, got {other:?}"),
    }
    let Some(shuffle) = change_zone.sub_ability.as_ref() else {
        panic!("exile destination should chain into shuffle");
    };
    assert!(matches!(&*shuffle.effect, Effect::Shuffle { .. }));
}

#[test]
fn beseech_the_mirror_search_exiles_and_has_hand_fallback() {
    let def = parse_effect_chain(
            "search your library for a card, exile it face down, then shuffle. if this spell was bargained, you may cast the exiled card without paying its mana cost if that spell's mana value is 4 or less. put the exiled card into your hand if it wasn't cast this way",
            AbilityKind::Spell,
        );

    let Some(exile) = def.sub_ability.as_ref() else {
        panic!("search should chain into exile");
    };
    assert!(matches!(
        &*exile.effect,
        Effect::ChangeZone {
            origin: Some(Zone::Library),
            destination: Zone::Exile,
            ..
        }
    ));

    let cast = exile
        .sub_ability
        .as_deref()
        .and_then(|shuffle| shuffle.sub_ability.as_deref())
        .expect("shuffle should chain into bargained cast");
    match &*cast.effect {
        Effect::CastFromZone {
            constraint:
                Some(CastPermissionConstraint::ManaValue {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Fixed { value: 4 },
                }),
            ..
        } => {}
        other => panic!("expected CastFromZone with mana-value constraint, got {other:?}"),
    }
    assert!(cast.optional);
    assert!(matches!(
        cast.condition,
        Some(AbilityCondition::AdditionalCostPaid { .. })
    ));
    assert!(
        cast.sub_ability.is_none(),
        "accepting the optional cast must not also run the hand fallback"
    );

    let hand_fallback = cast
        .else_ability
        .as_ref()
        .expect("condition-false path should put the exiled card into hand");
    assert!(matches!(
        &*hand_fallback.effect,
        Effect::ChangeZoneAll {
            origin: Some(Zone::Exile),
            destination: Zone::Hand,
            target: TargetFilter::TrackedSet { .. },
            ..
        }
    ));
}

#[test]
fn continuation_draw_then_discard() {
    let def = parse_effect_chain("draw two cards, then discard a card", AbilityKind::Spell);
    assert_json_snapshot!("continuation_draw_then_discard", def);
}

/// Issue #3296: the "If you do, discard that many cards" rider must read the
/// draw count via `PreviousEffectAmount`, not the combat-damage trigger's
/// `EventContextAmount` (which can equal the whole hand size).
#[test]
fn hordewing_skaab_discard_that_many_uses_previous_effect_amount() {
    let def = parse_effect_chain(
            "you may draw cards equal to the number of opponents dealt damage this way. If you do, discard that many cards.",
            AbilityKind::Spell,
        );
    let sub = def.sub_ability.as_ref().expect("discard rider sub_ability");
    assert!(matches!(
        &*sub.effect,
        Effect::Discard {
            count: QuantityExpr::Ref {
                qty: QuantityRef::PreviousEffectAmount { .. },
            },
            ..
        }
    ));
}

/// SHAPE. CR 608.2c: "that many" reads the trigger event when the discard opens
/// its ability, and the earlier instruction's result when a draw precedes it.
/// "For each card drawn this way" keeps its own reading.
#[test]
fn discard_that_many_binds_by_its_place_in_the_chain() {
    fn first_discard(def: &AbilityDefinition) -> Option<(usize, &QuantityExpr)> {
        std::iter::successors(Some(def), |def| def.sub_ability.as_deref())
            .enumerate()
            .find_map(|(depth, def)| match &*def.effect {
                Effect::Discard { count, .. } => Some((depth, count)),
                _ => None,
            })
    }

    let event = QuantityRef::EventContextAmount;
    let earlier = QuantityRef::PreviousEffectAmount {
        channel: crate::types::ability::DamageChannel::Total,
        aggregate: AggregateFunction::Sum,
    };
    let last_stand = normalize_card_name_refs(
        "Target opponent loses 2 life for each Swamp you control. Last Stand deals damage to target creature equal to the number of Mountains you control. Create a 1/1 green Saproling creature token for each Forest you control. You gain 2 life for each Plains you control. Draw a card for each Island you control, then discard that many cards.",
        "Last Stand",
    );
    // (card, effect text, whether the discard opens the chain, count)
    let rows = [
        (
            "Dreamstealer / Needle Specter",
            "that player discards that many cards",
            true,
            &event,
        ),
        ("Jagged Poppet", "discard that many cards", true, &event),
        (
            "Marina Vendrell's Grimoire",
            "discard that many cards. Then if you have no cards in hand, you lose the game",
            true,
            &event,
        ),
        (
            "Ancient Excavation",
            "Draw cards equal to the number of cards in your hand, then discard a card for each card drawn this way.",
            false,
            &event,
        ),
        (
            "Hordewing Skaab",
            "you may draw cards equal to the number of opponents dealt damage this way. If you do, discard that many cards.",
            false,
            &earlier,
        ),
        (
            "Horrid Shadowspinner",
            "you may draw cards equal to its power. If you do, discard that many cards.",
            false,
            &earlier,
        ),
        (
            "Varina, Lich Queen",
            "draw that many cards, then discard that many cards. You gain that much life.",
            false,
            &earlier,
        ),
        (
            "Laquatus's Creativity",
            "Target player draws cards equal to the number of cards in their hand, then discards that many cards.",
            false,
            &earlier,
        ),
        ("Last Stand", last_stand.as_str(), false, &earlier),
    ];
    // Every row is checked before failing, so one run names all wrong rows.
    let wrong: Vec<_> = rows
        .into_iter()
        .filter_map(|(card, text, opens, qty)| {
            let def = parse_effect_chain(text, AbilityKind::Spell);
            let (depth, count) =
                first_discard(&def).unwrap_or_else(|| panic!("{card}: no discard in {def:?}"));
            let expected = QuantityExpr::Ref { qty: qty.clone() };
            ((depth == 0) != opens || *count != expected)
                .then(|| format!("{card}: depth {depth}, {count:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "wrong bindings: {wrong:#?}");
}

#[test]
fn continuation_search_put_onto_battlefield_tapped_then_shuffle() {
    let def = parse_effect_chain(
            "search your library for a basic land card, put it onto the battlefield tapped, then shuffle",
            AbilityKind::Spell,
        );
    assert_json_snapshot!("continuation_search_battlefield_tapped_shuffle", def);
}

// -----------------------------------------------------------------------
// Group 2: Condition lifting
// -----------------------------------------------------------------------

#[test]
fn condition_if_then_draw() {
    let def = parse_effect_chain("if you control a creature, draw a card", AbilityKind::Spell);
    assert_json_snapshot!("condition_if_control_creature_draw", def);
}

#[test]
fn condition_unless_pay() {
    let def = parse_effect_chain(
        "counter target spell unless its controller pays {2}",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("condition_counter_unless_pays", def);
}

#[test]
fn condition_optional_you_may_draw() {
    let def = parse_effect_chain("you may draw a card", AbilityKind::Spell);
    assert_json_snapshot!("condition_you_may_draw", def);
}

#[test]
fn condition_you_may_pay_then_effect() {
    let def = parse_effect_chain(
        "you may pay {2}. if you do, draw a card",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("condition_you_may_pay_if_do_draw", def);
}

// -----------------------------------------------------------------------
// Group 3: Delayed-trigger wrapping
// -----------------------------------------------------------------------

#[test]
fn delayed_trigger_at_beginning_of_next_end_step() {
    let def = parse_effect_chain(
        "at the beginning of the next end step, sacrifice it",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("delayed_trigger_next_end_step_sacrifice", def);
}

#[test]
fn delayed_trigger_beginning_of_next_upkeep() {
    let def = parse_effect_chain(
        "at the beginning of your next upkeep, draw a card",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("delayed_trigger_next_upkeep_draw", def);
}

#[test]
fn delayed_trigger_until_end_of_turn() {
    let def = parse_effect_chain(
        "target creature gets +3/+3 until end of turn",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("delayed_until_end_of_turn_pump", def);
}

#[test]
fn delayed_trigger_exile_return_end_step() {
    let def = parse_effect_chain(
            "exile target creature. return it to the battlefield under its owner's control at the beginning of the next end step",
            AbilityKind::Spell,
        );
    assert_json_snapshot!("delayed_exile_return_next_end_step", def);
}

/// Walks a parsed chain to the `ChangeZone` nested inside the first
/// `CreateDelayedTrigger` reachable via `sub_ability`. Returns `(origin,
/// is_parent_target)`.
fn delayed_return_change_zone(def: &AbilityDefinition) -> (Option<Zone>, bool) {
    let mut cursor = Some(def);
    while let Some(node) = cursor {
        if let Effect::CreateDelayedTrigger { effect, .. } = &*node.effect {
            if let Effect::ChangeZone { origin, target, .. } = &*effect.effect {
                return (*origin, matches!(target, TargetFilter::ParentTarget));
            }
        }
        cursor = node.sub_ability.as_deref();
    }
    panic!("no delayed-trigger ChangeZone found in chain");
}

/// CR 603.7c: real Flickerwisp phrasing ("return that card") stamps the
/// prior exile clause's destination as the delayed return's expected origin.
/// Regression guard for the anaphor-detector-gating defect.
#[test]
fn delayed_return_stamps_exile_origin_for_that_card_phrasing() {
    let def = parse_effect_chain(
            "exile target creature. return that card to the battlefield at the beginning of the next end step",
            AbilityKind::Spell,
        );
    let (origin, is_parent) = delayed_return_change_zone(&def);
    assert_eq!(origin, Some(Zone::Exile));
    assert!(is_parent);
}

/// SHOULD-FIX 1: a top-level `ParentTarget` `ChangeZone` NOT wrapped in a
/// `CreateDelayedTrigger` must keep `origin == None` — only delayed snapshot
/// returns are stamped.
#[test]
fn non_delayed_parent_target_change_zone_not_stamped() {
    let mut prev = Effect::ChangeZone {
        actor: crate::types::ability::LibraryInstructionActor::Controller,
        library_shuffle: Default::default(),
        enters_modified_if: None,
        origin: None,
        destination: Zone::Exile,
        target: TargetFilter::ParentTarget,
        owner_library: false,
        enter_transformed: false,
        enters_under: None,
        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
        enters_attacking: false,
        up_to: false,
        enter_with_counters: vec![],
        conditional_enter_with_counters: vec![],
        face_down_profile: None,
    };
    // Non-delayed top-level ParentTarget return.
    stamp_delayed_returns(&mut prev, Zone::Exile);
    match prev {
        Effect::ChangeZone { origin, .. } => assert_eq!(origin, None),
        _ => unreachable!(),
    }
}

/// No spurious stamp on a non-snapshot delayed clause (draw a card).
#[test]
fn delayed_non_snapshot_clause_not_stamped() {
    let def = parse_effect_chain(
        "exile target creature. at the beginning of the next end step, draw a card",
        AbilityKind::Spell,
    );
    // The delayed clause has no ChangeZone — walk it and confirm no panic-free
    // ChangeZone exists; if a CreateDelayedTrigger is present its inner effect
    // is Draw, not ChangeZone.
    let mut cursor = Some(&def);
    let mut saw_delayed = false;
    while let Some(node) = cursor {
        if let Effect::CreateDelayedTrigger { effect, .. } = &*node.effect {
            saw_delayed = true;
            assert!(
                !matches!(&*effect.effect, Effect::ChangeZone { .. }),
                "delayed draw clause must not become a ChangeZone"
            );
        }
        cursor = node.sub_ability.as_deref();
    }
    assert!(saw_delayed, "expected a delayed-trigger clause");
}

/// NIT 2 (mandatory): `stamp_inside_delayed` reads the prior clause's
/// `destination` rather than hard-coding `Exile`. Synthetic two-clause IR with
/// a non-Exile prior destination (Hand) proves the helper tracks `destination`.
#[test]
fn delayed_return_stamps_non_exile_prior_destination() {
    let inner_return = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            enters_modified_if: None,
            origin: None,
            destination: Zone::Battlefield,
            target: TargetFilter::ParentTarget,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
        },
    );
    let mut delayed = Effect::CreateDelayedTrigger {
        condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
        effect: Box::new(inner_return),
        uses_tracked_set: false,
    };
    // Prior clause placed the referent in Hand, not Exile.
    stamp_delayed_returns(&mut delayed, Zone::Hand);
    match delayed {
        Effect::CreateDelayedTrigger { effect, .. } => match &*effect.effect {
            Effect::ChangeZone { origin, .. } => assert_eq!(*origin, Some(Zone::Hand)),
            _ => unreachable!(),
        },
        _ => unreachable!(),
    }
}

// -----------------------------------------------------------------------
// Group 4: Sub_ability assembly
// -----------------------------------------------------------------------

#[test]
fn assembly_two_clause_chain() {
    let def = parse_effect_chain(
        "target creature gets +2/+2 until end of turn. draw a card",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("assembly_two_clause_pump_draw", def);
}

#[test]
fn assembly_three_clause_chain() {
    let def = parse_effect_chain(
        "destroy target creature. its controller loses 2 life. you gain 2 life",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("assembly_three_clause_destroy_lose_gain", def);
}

#[test]
fn assembly_each_opponent_discard() {
    let def = parse_effect_chain("each opponent discards a card", AbilityKind::Spell);
    assert_json_snapshot!("assembly_each_opponent_discard", def);
}

#[test]
fn assembly_gain_life_and_draw() {
    let def = parse_effect_chain("you gain 3 life. draw a card", AbilityKind::Spell);
    assert_json_snapshot!("assembly_gain_life_draw", def);
}

#[test]
fn assembly_create_token_and_pump() {
    let def = parse_effect_chain(
        "create a 1/1 white Soldier creature token. put a +1/+1 counter on it",
        AbilityKind::Spell,
    );
    assert_json_snapshot!("assembly_create_token_put_counter", def);
}

/// CR 400.1 + CR 201.2: the same-name graveyard-return tail must follow the
/// DESTINATION the card names, not one baked into the recognizer.
///
/// Echoing Return — "Return target creature card and all other cards with the
/// same name as that card from your graveyard to your hand." — is the card this
/// fixes. The recognizer matched a literal marker ending "... to the
/// battlefield", so a hand destination failed the match outright and the entire
/// same-name clause was dropped: the spell returned its single target and left
/// every other copy in the graveyard, with no parse warning to show for it.
///
/// Revert-failing: restore "to the battlefield" into the marker string and the
/// `to your hand` case below loses its tail (`sub_ability` is `None`).
///
/// The `to your hand tapped` case is the paired negative. CR 110.5b + CR 110.5d:
/// 110.5b sets the default entry state, and 110.5d is the rule that actually makes
/// status battlefield-only ("cards not on the battlefield are neither tapped nor
/// untapped"), so "tapped" is admitted only on the battlefield arm. The repo pairs
/// these two for exactly this proposition at
/// `game/conditions.rs::eval_source_is_tapped_on_battlefield` (the zone-guarded tap
/// predicate) and its scope-parameterized sibling `StaticCondition::IsTapped` in
/// `types/ability.rs`.
#[test]
fn same_name_graveyard_return_follows_the_named_destination() {
    let to_hand = parse_effect_chain(
        "Return target creature card and all other cards with the same name as that card from your graveyard to your hand.",
        AbilityKind::Spell,
    );
    let Effect::ChangeZone { destination, .. } = &*to_hand.effect else {
        panic!("expected a primary ChangeZone, got {:?}", to_hand.effect);
    };
    assert_eq!(
        *destination,
        Zone::Hand,
        "primary must follow the card's text"
    );

    let tail = to_hand
        .sub_ability
        .as_ref()
        .expect("the same-name tail must survive a hand destination");
    let Effect::ChangeZoneAll {
        origin,
        destination,
        target,
        enter_tapped,
        ..
    } = &*tail.effect
    else {
        panic!("expected a ChangeZoneAll tail, got {:?}", tail.effect);
    };
    assert_eq!(*origin, Some(Zone::Graveyard));
    assert_eq!(
        *destination,
        Zone::Hand,
        "the tail must land where the target does"
    );
    // CR 110.5d: a card in hand has no tapped status, so the hand arm must carry
    // no entry state at all — neither Tapped nor an explicit Untapped.
    assert!(
        enter_tapped.is_unspecified(),
        "a hand destination has no entry tap state, got {enter_tapped:?}"
    );
    let TargetFilter::Typed(tf) = target else {
        panic!("expected a typed tail filter, got {target:?}");
    };
    assert!(
        tf.properties.contains(&FilterProp::SameNameAsParentTarget),
        "the tail is the same-NAME group, got {:?}",
        tf.properties
    );

    // Reach-guard: the battlefield destination this recognizer already served
    // (Rat King, Verminister) must be untouched, so the assertions above are
    // about the DESTINATION and not about the tail being broken outright.
    let to_battlefield = parse_effect_chain(
        "Return target creature card and all other cards with the same name as that card from your graveyard to the battlefield tapped.",
        AbilityKind::Spell,
    );
    let Effect::ChangeZoneAll {
        destination,
        enter_tapped,
        ..
    } = &*to_battlefield
        .sub_ability
        .as_ref()
        .expect("battlefield tail must still be built")
        .effect
    else {
        panic!("expected a ChangeZoneAll tail for the battlefield case");
    };
    assert_eq!(*destination, Zone::Battlefield);
    assert!(enter_tapped.is_tapped(), "tapped must still reach the tail");

    // Paired negative, CR 110.5b + CR 110.5d: status is battlefield-only, so this
    // recognizer must decline rather than invent a tapped hand entry.
    let nonsense = parse_effect_chain(
        "Return target creature card and all other cards with the same name as that card from your graveyard to your hand tapped.",
        AbilityKind::Spell,
    );
    assert!(
        nonsense.sub_ability.is_none(),
        "a tapped hand destination must not parse through this recognizer, got {:?}",
        nonsense.sub_ability
    );

    // ...and the refusal must come from the DESTINATION ARM itself, not from the
    // caller's `all_consuming` rejecting leftover residue. Those are different
    // failures: the second would still accept "to your hand tapped" anywhere the
    // caller happened to be laxer about the tail.
    assert!(
        super::parse_same_name_return_destination("your hand tapped.").is_err(),
        "the pairing match must refuse a tapped hand destination on its own"
    );
    assert!(
        super::parse_same_name_return_destination("the battlefield tapped.").is_ok(),
        "reach-guard: the battlefield arm must still admit tapped"
    );
    // CR 110.5b: without "tapped" the battlefield arm sets no entry override.
    assert_eq!(
        super::parse_same_name_return_destination("the battlefield.")
            .ok()
            .map(|(_, parsed)| parsed),
        Some((
            Zone::Battlefield,
            crate::types::zones::EtbTapState::Unspecified
        )),
        "an unqualified battlefield destination enters with no tap override"
    );
    // Bounded on purpose: zones this recognizer does not model must decline here
    // rather than receive a confidently wrong ChangeZoneAll.
    for unmodelled in [
        "your library.",
        "exile.",
        "your graveyard.",
        "the command zone.",
    ] {
        assert!(
            super::parse_same_name_return_destination(unmodelled).is_err(),
            "{unmodelled:?} is outside the modelled destinations and must decline"
        );
    }
}

#[test]
fn return_target_and_same_name_from_your_graveyard_carries_zone_and_mass_tail() {
    let def = parse_effect_chain(
            "Return target creature card and all other cards with the same name as that card from your graveyard to the battlefield tapped.",
            AbilityKind::Activated,
        );

    let Effect::ChangeZone {
        origin,
        destination,
        target,
        enter_tapped,
        ..
    } = &*def.effect
    else {
        panic!("expected primary ChangeZone, got {:?}", def.effect);
    };
    assert_eq!(*origin, Some(Zone::Graveyard));
    assert_eq!(*destination, Zone::Battlefield);
    assert!(enter_tapped.is_tapped());
    let TargetFilter::Typed(primary) = target else {
        panic!("expected typed primary target, got {0:?}", target);
    };
    assert!(primary.properties.contains(&FilterProp::InZone {
        zone: Zone::Graveyard
    }));
    assert!(
        primary.properties.contains(&FilterProp::Owned {
            controller: ControllerRef::You
        }),
        "from your graveyard should be owner-scoped, got {:?}",
        primary.properties
    );

    let same_name = def.sub_ability.as_ref().expect("expected same-name tail");
    let Effect::ChangeZoneAll {
        actor: _,
        origin,
        destination,
        target,
        enters_under,
        enter_tapped,
        enters_attacking: false,
        enter_with_counters: _,
        conditional_enter_with_counters: _,
        face_down_profile: None,
        library_position: None,
        library_shuffle: _,
        random_order: false,
        host_restriction: None,
    } = &*same_name.effect
    else {
        panic!("expected ChangeZoneAll tail, got {:?}", same_name.effect);
    };
    assert_eq!(*origin, Some(Zone::Graveyard));
    assert_eq!(*destination, Zone::Battlefield);
    assert_eq!(*enters_under, None);
    assert!(enter_tapped.is_tapped());
    let TargetFilter::Typed(tail) = target else {
        panic!("expected typed same-name tail, got {0:?}", target);
    };
    assert!(tail.properties.contains(&FilterProp::InZone {
        zone: Zone::Graveyard
    }));
    assert!(tail.properties.contains(&FilterProp::Owned {
        controller: ControllerRef::You
    }));
    assert!(tail
        .properties
        .contains(&FilterProp::SameNameAsParentTarget));
}

/// Shilgengar, Sire of Famine. The count position's equal-to chain reads "its
/// toughness" as the anaphoric object, which the runtime binds to the
/// sacrificed Angel (CR 608.2k; `count_slot_fail_closed_runtime.rs`
/// `shilgengar_angel_instead_creates_toughness_bloods`).
#[test]
fn cost_paid_object_instead_clause_reads_its_toughness_anaphorically() {
    let def = parse_effect_chain(
            "Create a Blood token. If you sacrificed an Angel this way, create a number of Blood tokens equal to its toughness instead.",
            AbilityKind::Activated,
        );

    assert!(matches!(
        *def.effect,
        Effect::Token {
            count: QuantityExpr::Fixed { value: 1 },
            ..
        }
    ));

    let instead = def.sub_ability.as_ref().expect("expected instead branch");
    assert!(matches!(
        instead.condition,
        Some(AbilityCondition::ConditionInstead { ref inner })
            if matches!(
                **inner,
                AbilityCondition::CostPaidObjectMatchesFilter {
                    filter: TargetFilter::Typed(TypedFilter { ref type_filters, .. })
                } if type_filters.iter().any(|filter| {
                    matches!(filter, TypeFilter::Subtype(subtype) if subtype == "Angel")
                })
            )
    ));
    assert!(matches!(
        *instead.effect,
        Effect::Token {
            count: QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::Anaphoric
                }
            },
            ..
        }
    ));
}

#[test]
fn returned_creatures_can_receive_counters_and_additive_type_followup() {
    let def = parse_effect_chain(
            "Return each creature card from your graveyard to the battlefield with a finality counter on it. Those creatures are Vampires in addition to their other types.",
            AbilityKind::Activated,
        );

    // CR 400.7: "return each ... to the battlefield" is a mass move, so it
    // lowers to `ChangeZoneAll` (not single-target `ChangeZone`) even though
    // a `finality` counter rides along — the counters are threaded through.
    let Effect::ChangeZoneAll {
        enter_with_counters,
        ..
    } = &*def.effect
    else {
        panic!("expected ChangeZoneAll, got {:?}", def.effect);
    };
    assert_eq!(
        enter_with_counters,
        &vec![(CounterType::Finality, QuantityExpr::Fixed { value: 1 },)]
    );

    let subtype_followup = def.sub_ability.as_ref().expect("expected subtype followup");
    assert_eq!(subtype_followup.duration, Some(Duration::Permanent));
    let Effect::GenericEffect {
        static_abilities,
        duration,
        target,
        end_cost: _,
    } = &*subtype_followup.effect
    else {
        panic!("expected GenericEffect, got {:?}", subtype_followup.effect);
    };
    assert_eq!(*duration, Some(Duration::Permanent));
    assert_eq!(*target, None);
    assert!(static_abilities.iter().any(|static_def| {
        matches!(
            static_def.affected,
            Some(TargetFilter::TrackedSet {
                id: TrackedSetId(0)
            })
        ) && static_def.modifications.iter().any(|modification| {
            matches!(
                modification,
                ContinuousModification::AddSubtype { subtype } if subtype == "Vampire"
            )
        }) && !static_def.modifications.iter().any(|modification| {
            matches!(
                modification,
                ContinuousModification::RemoveAllSubtypes { .. }
            )
        })
    }));
}

#[test]
fn countered_creatures_can_receive_tracked_set_keyword_followup() {
    let def = parse_effect_chain(
            "Put a +1/+1 counter on each creature you control. Those creatures gain flying until your next turn.",
            AbilityKind::Activated,
        );

    assert!(
        matches!(&*def.effect, Effect::PutCounterAll { .. }),
        "expected PutCounterAll, got {:?}",
        def.effect
    );

    let keyword_followup = def.sub_ability.as_ref().expect("expected keyword followup");
    let Effect::GenericEffect {
        static_abilities,
        target,
        ..
    } = &*keyword_followup.effect
    else {
        panic!("expected GenericEffect, got {:?}", keyword_followup.effect);
    };
    assert!(matches!(
        target,
        None | Some(TargetFilter::TrackedSet {
            id: TrackedSetId(0)
        })
    ));
    assert!(static_abilities.iter().any(|static_def| {
        matches!(
            static_def.affected,
            Some(TargetFilter::TrackedSet {
                id: TrackedSetId(0)
            })
        ) && static_def.modifications.iter().any(|modification| {
            matches!(
                modification,
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying
                }
            )
        })
    }));
}

#[test]
fn returned_target_can_receive_contracted_additive_type_followup() {
    let def = parse_effect_chain(
            "Return target creature card from a graveyard to the battlefield under your control. It's a Phyrexian in addition to its other types.",
            AbilityKind::Activated,
        );

    assert!(
        matches!(&*def.effect, Effect::ChangeZone { .. }),
        "expected ChangeZone, got {:?}",
        def.effect
    );

    let subtype_followup = def.sub_ability.as_ref().expect("expected subtype followup");
    assert_eq!(subtype_followup.duration, Some(Duration::Permanent));
    let Effect::GenericEffect {
        static_abilities,
        duration,
        target,
        end_cost: _,
    } = &*subtype_followup.effect
    else {
        panic!("expected GenericEffect, got {:?}", subtype_followup.effect);
    };
    assert_eq!(*duration, Some(Duration::Permanent));
    assert_eq!(*target, Some(TargetFilter::ParentTarget));
    assert!(static_abilities.iter().any(|static_def| {
        static_def.modifications.iter().any(|modification| {
            matches!(
                modification,
                ContinuousModification::AddSubtype { subtype } if subtype == "Phyrexian"
            )
        })
    }));
}

/// std BATCH 12 (Brilliance Unleashed class): a returned permanent followed by
/// a non-additive copula animation — "Return target X ... It's a 3/3 Robot
/// artifact creature with flying" — must lower the animation to a `GenericEffect`
/// bound to `ParentTarget` (the returned object), NOT `Effect::Unimplemented`
/// and NOT `SelfRef`. CR 205.1a + CR 613.1d (Layer 4 type set + Layer 7b base
/// P/T). Revert-discriminating on the `try_parse_contracted_subject_additive_type_clause`
/// animation fallback: without it the followup is `Effect::Unimplemented`.
#[test]
fn returned_target_receives_non_additive_animation_bound_to_parent() {
    let def = parse_effect_chain(
            "Return target artifact card from your graveyard to the battlefield. It's a 3/3 Robot artifact creature with flying.",
            AbilityKind::Activated,
        );
    assert!(
        matches!(&*def.effect, Effect::ChangeZone { .. }),
        "expected ChangeZone head, got {:?}",
        def.effect
    );
    let followup = def
        .sub_ability
        .as_ref()
        .expect("expected animation followup");
    let Effect::GenericEffect {
        static_abilities,
        target,
        ..
    } = &*followup.effect
    else {
        panic!("expected GenericEffect followup, got {:?}", followup.effect);
    };
    assert_eq!(*target, Some(TargetFilter::ParentTarget));
    assert!(static_abilities
        .iter()
        .all(|sd| matches!(sd.affected, Some(TargetFilter::ParentTarget))));
    let mods = &static_abilities[0].modifications;
    assert!(mods
        .iter()
        .any(|m| matches!(m, ContinuousModification::SetPower { value: 3 })));
    assert!(mods.iter().any(|m| matches!(
        m,
        ContinuousModification::AddKeyword {
            keyword: crate::types::keywords::Keyword::Flying
        }
    )));
    assert!(mods.iter().any(|m| matches!(
        m,
        ContinuousModification::AddSubtype { subtype } if subtype == "Robot"
    )));
}

/// std BATCH 12 honest-defer gate: the same non-additive copula animation
/// joined by a bare "and" to an *anaphoric* "Return it" (no fresh typed
/// referent in scope — Brilliance Unleashed's modal-else branch) must NOT
/// silently animate the source permanent. The animation fallback's
/// ParentTarget-bind gate declines, so the conjunct honest-defers to
/// `Effect::unimplemented` rather than producing a wrong `SelfRef` binding.
#[test]
fn anaphoric_return_then_animation_honest_defers_when_no_parent_referent() {
    let def = parse_effect_chain(
            "Otherwise, return it to the battlefield and it's a 3/3 Robot artifact creature with flying.",
            AbilityKind::Activated,
        );
    let mut found_unimplemented = false;
    let mut cursor: Option<&AbilityDefinition> = Some(&def);
    while let Some(node) = cursor {
        if matches!(&*node.effect, Effect::Unimplemented { .. }) {
            found_unimplemented = true;
        }
        // Walk both the sequential sub_ability chain and any else_ability.
        if let Some(else_ab) = &node.else_ability {
            let mut else_cursor: Option<&AbilityDefinition> = Some(else_ab);
            while let Some(en) = else_cursor {
                if matches!(&*en.effect, Effect::Unimplemented { .. }) {
                    found_unimplemented = true;
                }
                else_cursor = en.sub_ability.as_deref();
            }
        }
        cursor = node.sub_ability.as_deref();
    }
    assert!(
        found_unimplemented,
        "anaphoric return + animation with no parent referent must honest-defer \
             to Effect::Unimplemented (not a wrong SelfRef animation), got {def:#?}"
    );
}

#[test]
fn plural_still_lands_retains_land_core_type_not_lands_subtype() {
    let def = parse_effect_chain("They're still lands.", AbilityKind::Activated);
    let Effect::GenericEffect {
        static_abilities, ..
    } = &*def.effect
    else {
        panic!("expected GenericEffect, got {:?}", def.effect);
    };
    let mods = &static_abilities[0].modifications;
    assert!(mods.iter().any(|m| matches!(
        m,
        ContinuousModification::AddType {
            core_type: CoreType::Land
        }
    )));
    assert!(!mods.iter().any(|m| matches!(
        m,
        ContinuousModification::AddSubtype { subtype } if subtype == "Lands"
    )));
}

#[test]
fn leading_cast_from_graveyard_condition_scopes_over_then_put_transformed_chain() {
    let def = parse_effect_chain(
            "If this spell was cast from a graveyard, exile it, then put it onto the battlefield transformed under its owner's control with a finality counter on it.",
            AbilityKind::Spell,
        );

    assert_eq!(
        def.condition,
        Some(AbilityCondition::WasCast {
            zone: Some(Zone::Graveyard)
        })
    );
    assert!(matches!(
        *def.effect,
        Effect::ChangeZone {
            destination: Zone::Exile,
            target: TargetFilter::ParentTarget,
            ..
        }
    ));

    let put = def.sub_ability.as_ref().expect("expected then-put clause");
    assert_eq!(
        put.condition,
        Some(AbilityCondition::WasCast {
            zone: Some(Zone::Graveyard)
        })
    );
    let Effect::ChangeZone {
        destination,
        target,
        enter_transformed,
        enters_under,
        enter_with_counters,
        ..
    } = &*put.effect
    else {
        panic!("expected transformed ChangeZone, got {:?}", put.effect);
    };
    assert_eq!(*destination, Zone::Battlefield);
    assert_eq!(*target, TargetFilter::ParentTarget);
    assert!(
        *enter_transformed,
        "expected transformed battlefield entry, got {:?}",
        put.effect
    );
    assert_eq!(*enters_under, None);
    assert_eq!(
        enter_with_counters,
        &vec![(CounterType::Finality, QuantityExpr::Fixed { value: 1 },)]
    );
}

#[test]
fn sylvan_library_followup_parses_drawn_this_turn_choice() {
    let def = parse_effect_chain(
            "You may draw two additional cards. If you do, choose two cards in your hand drawn this turn. For each of those cards, pay 4 life or put the card on top of your library.",
            AbilityKind::Spell,
        );

    assert!(def.optional);
    assert!(matches!(
        &*def.effect,
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 2 },
            ..
        }
    ));
    let followup = def.sub_ability.as_ref().expect("expected followup");
    assert_eq!(
        followup.condition,
        Some(AbilityCondition::effect_performed())
    );
    assert!(followup.sub_ability.is_none());
    assert!(matches!(
        &*followup.effect,
        Effect::ChooseDrawnThisTurnPayOrTopdeck {
            count: QuantityExpr::Fixed { value: 2 },
            life_payment: QuantityExpr::Fixed { value: 4 },
            player: TargetFilter::Controller,
        }
    ));
}

/// CR 611.2b + CR 703.4q: "Until end of turn, you don't lose unspent red
/// mana as steps and phases end." (The Last Agni Kai) parses as a spell
/// effect that installs a turn-scoped `StepEndUnspentMana { Retain }`
/// static via `Effect::GenericEffect`. The static carries both a `mode`
/// and an `AddStaticMode` modification so `register_transient_effect`
/// can propagate the rule to the controller via `SpecificPlayer`.
#[test]
fn until_end_of_turn_retain_unspent_color_mana_installs_generic_effect() {
    use crate::types::ability::Duration;
    use crate::types::mana::{ManaColor, StepEndManaAction};
    use crate::types::statics::StaticMode;
    let def = parse_effect_chain(
        "Until end of turn, you don't lose unspent red mana as steps and phases end.",
        AbilityKind::Spell,
    );
    let Effect::GenericEffect {
        ref static_abilities,
        duration,
        ..
    } = *def.effect
    else {
        panic!("expected GenericEffect, got {:?}", def.effect);
    };
    assert_eq!(duration, Some(Duration::UntilEndOfTurn));
    assert_eq!(static_abilities.len(), 1);
    assert_eq!(
        static_abilities[0].mode,
        StaticMode::StepEndUnspentMana {
            filter: Some(ManaColor::Red),
            action: StepEndManaAction::Retain,
        }
    );
    assert_eq!(static_abilities[0].affected, Some(TargetFilter::Controller));
}

// Crafty Cutpurse parser regression. Pre-fix the trigger effect parsed as
// `Effect::Unimplemented { name: "each", ... }` because no specialized
// parser recognized the controller-redirect phrasing — so even though the
// engine's replacement pipeline can express the redirect, the trigger
// never installed it. This test pins the parser shape end-to-end.
#[test]
fn crafty_cutpurse_oracle_text_parses_to_token_controller_redirect() {
    let e = parse_effect(
            "each token that would be created under an opponent's control this turn is created under your control instead",
        );
    let Effect::AddTargetReplacement {
        replacement,
        target,
    } = e
    else {
        panic!("expected AddTargetReplacement, got {e:?}");
    };
    // CR 113.7a: the redirect is installed floating, not on the source.
    assert_eq!(target.filter(), Some(&TargetFilter::None));
    assert_eq!(replacement.event, ReplacementEvent::CreateToken);
    assert_eq!(replacement.token_owner_scope, Some(ControllerRef::Opponent));
    assert_eq!(replacement.token_owner_redirect, Some(ControllerRef::You));
    assert_eq!(
        replacement.expiry,
        Some(RestrictionExpiry::EndOfTurn),
        "Crafty Cutpurse's redirect is bounded to 'this turn' — must expire at EOT"
    );
}

/// CR 608.2c + CR 109.4 (issue #409): Gluntch, the Bestower's end-step
/// "choose a player … choose a second player to … choose a third player
/// to …" chain decomposes into three `Choose(Player)` nodes. The dependent
/// effects bind to the chosen player via `ControllerRef::ChosenPlayer`, and
/// the 2nd/3rd choose clauses no longer fall back to `Unimplemented`.
#[test]
fn strax_choose_a_player_at_random_records_random_selection() {
    // CR 608.2d (override): Strax, Sontaran Nurse — "Choose a player at
    // random. When you do, ~ fights another target creature that player
    // controls." The Choose(Player) must record TargetSelectionMode::Random
    // and keep the dependent reflexive Fight as a WhenYouDo sub.
    let def = parse_effect_chain(
        "Choose a player at random. When you do, Strax fights another target \
             creature that player controls.",
        AbilityKind::Spell,
    );
    match def.effect.as_ref() {
        Effect::Choose {
            choice_type:
                ChoiceType::Player {
                    distinctness: PlayerChoiceDistinctness::Independent,
                },
            selection,
            ..
        } => assert_eq!(*selection, TargetSelectionMode::Random),
        other => panic!("expected random Choose(Player), got {other:?}"),
    }
}

#[test]
fn gluntch_choose_player_chain_parses_with_chosen_player_scopes() {
    let def = parse_effect_chain(
        "choose a player. They put two +1/+1 counters on a creature they \
             control. Choose a second player to draw a card. Then choose a \
             third player to create two Treasure tokens.",
        AbilityKind::Spell,
    );

    // Node 0: the first `Choose(Player)` — no ordinal, so the default
    // `Independent` distinctness applies (CR 608.2c; issue #6381 confirms the
    // bare "choose a player" must NOT exclude prior choices).
    assert!(
        matches!(
            def.effect.as_ref(),
            Effect::Choose {
                choice_type: ChoiceType::Player {
                    distinctness: PlayerChoiceDistinctness::Independent
                },
                ..
            }
        ),
        "first node must be Choose(Player) with Independent distinctness, got {:?}",
        def.effect
    );

    // Node 1: PutCounter on a creature controlled by the 1st chosen player.
    let node1 = def.sub_ability.as_ref().expect("PutCounter node");
    let Effect::PutCounter { target, .. } = node1.effect.as_ref() else {
        panic!("node 1 must be PutCounter, got {:?}", node1.effect);
    };
    let TargetFilter::Typed(tf) = target else {
        panic!("PutCounter target must be Typed, got {0:?}", target);
    };
    assert_eq!(
        tf.controller,
        Some(ControllerRef::ChosenPlayer { index: 0 }),
        "the +1/+1 counters go on a creature the 1st chosen player controls"
    );

    // Node 2: the second `Choose(Player)` — "a second player" carries the
    // ordinal, so it must be `DistinctFromPriorChoices` (Gluntch's "three
    // distinct players" ruling).
    let node2 = node1.sub_ability.as_ref().expect("2nd Choose node");
    assert!(
        matches!(
            node2.effect.as_ref(),
            Effect::Choose {
                choice_type: ChoiceType::Player {
                    distinctness: PlayerChoiceDistinctness::DistinctFromPriorChoices
                },
                ..
            }
        ),
        "node 2 must be Choose(Player) with DistinctFromPriorChoices — not Unimplemented — got {:?}",
        node2.effect
    );

    // Node 3: Draw by the 2nd chosen player.
    let node3 = node2.sub_ability.as_ref().expect("Draw node");
    let Effect::Draw { target, .. } = node3.effect.as_ref() else {
        panic!("node 3 must be Draw, got {:?}", node3.effect);
    };
    assert_eq!(
        target.chosen_player_index(),
        Some(1),
        "the 2nd chosen player draws the card"
    );

    // Node 4: the third `Choose(Player)` — "a third player" carries the
    // ordinal, so it must be `DistinctFromPriorChoices` too.
    let node4 = node3.sub_ability.as_ref().expect("3rd Choose node");
    assert!(
        matches!(
            node4.effect.as_ref(),
            Effect::Choose {
                choice_type: ChoiceType::Player {
                    distinctness: PlayerChoiceDistinctness::DistinctFromPriorChoices
                },
                ..
            }
        ),
        "node 4 must be Choose(Player) with DistinctFromPriorChoices — not Unimplemented — got {:?}",
        node4.effect
    );

    // Node 5: Treasure tokens owned by the 3rd chosen player.
    let node5 = node4.sub_ability.as_ref().expect("Token node");
    let Effect::Token { owner, .. } = node5.effect.as_ref() else {
        panic!("node 5 must be Token, got {:?}", node5.effect);
    };
    assert_eq!(
        owner.chosen_player_index(),
        Some(2),
        "the 3rd chosen player creates (owns) the Treasure tokens"
    );
}

/// Issue #534 — Skullwinder's ETB trigger must decompose into the ordered
/// chain `ChangeZone` (caster's graveyard) → `Choose { Opponent }` → `ChangeZone`
/// whose target filter carries `FilterProp::Owned { ChosenPlayer { 0 } }`.
/// The pre-fix parser dropped "then choose an opponent" entirely and left
/// the dependent return scoped to `ScopedPlayer`, which falls back to the
/// caster — the agency bug. CR 608.2c (rules of English: "That player" is
/// the just-chosen opponent) + CR 109.4 (the returned card is *owned*).
#[test]
fn skullwinder_etb_parses_choose_opponent() {
    let parsed = crate::parser::oracle::parse_oracle_text(
        "Deathtouch\nWhen this creature enters, return target card from your \
             graveyard to your hand, then choose an opponent. That player returns \
             a card from their graveyard to their hand.",
        "Skullwinder",
        &[],
        &["Creature".to_string()],
        &["Snake".to_string()],
    );

    let trigger = parsed
        .triggers
        .first()
        .expect("Skullwinder has an ETB trigger");
    let chain = trigger
        .execute
        .as_ref()
        .expect("ETB trigger has an execute chain");

    // Node 1: return the caster's own graveyard card.
    assert!(
        matches!(
            chain.effect.as_ref(),
            Effect::ChangeZone {
                origin: Some(Zone::Graveyard),
                destination: Zone::Hand,
                ..
            }
        ),
        "node 1 must return caster's graveyard card to hand, got {:?}",
        chain.effect
    );

    // Node 2: choose an opponent.
    let choose = chain
        .sub_ability
        .as_ref()
        .expect("node 2 — Choose(Opponent)");
    assert!(
        matches!(
            choose.effect.as_ref(),
            Effect::Choose {
                choice_type: ChoiceType::Opponent { .. },
                ..
            }
        ),
        "node 2 must be Choose {{ Opponent }} — not dropped/Unimplemented — got {:?}",
        choose.effect
    );

    // Node 3: the chosen opponent returns a card from THEIR graveyard.
    let return_to_hand = choose
        .sub_ability
        .as_ref()
        .expect("node 3 — chosen player's return");
    let Effect::ChangeZone {
        origin: Some(Zone::Graveyard),
        destination: Zone::Hand,
        target,
        ..
    } = return_to_hand.effect.as_ref()
    else {
        panic!(
            "node 3 must return from graveyard to hand, got {:?}",
            return_to_hand.effect
        );
    };
    let TargetFilter::Typed(tf) = target else {
        panic!(
            "node 3 return target must be a Typed filter, got {0:?}",
            target
        );
    };
    assert!(
        tf.properties.iter().any(|prop| matches!(
            prop,
            FilterProp::Owned {
                controller: ControllerRef::ChosenPlayer { index: 0 }
            }
        )),
        "node 3 return filter must scope ownership to ChosenPlayer {{ index: 0 }}, \
             got properties {:?}",
        tf.properties
    );
    // No ScopedPlayer ref may survive anywhere — that is the wrong-player bug.
    assert!(
        tf.controller != Some(ControllerRef::ScopedPlayer)
            && !tf.properties.iter().any(|prop| matches!(
                prop,
                FilterProp::Owned {
                    controller: ControllerRef::ScopedPlayer
                }
            )),
        "no ScopedPlayer ref may survive in the chain, got {tf:?}"
    );
}

// -----------------------------------------------------------------------
// Balance equalization parser arms (parse_balance_equalization_ir)
// -----------------------------------------------------------------------

/// Assert a `Difference { ObjectCount(Land, You), ControlledByEachPlayer }`
/// sacrifice link with `player_scope: All`.
fn assert_land_sacrifice_clause(def: &AbilityDefinition) {
    assert_eq!(def.player_scope, Some(PlayerFilter::All));
    assert_eq!(def.sub_link, SubAbilityLink::SequentialSibling);
    let Effect::Sacrifice {
        target,
        count: crate::types::ability::SacrificeSelection::Count(count),
        ..
    } = &*def.effect
    else {
        panic!("expected Effect::Sacrifice, got {:?}", def.effect);
    };
    assert!(
        matches!(
            target,
            TargetFilter::Typed(tf)
                if tf.controller == Some(ControllerRef::You)
                && tf.type_filters == vec![TypeFilter::Land]
        ),
        "sacrifice target must be lands you control, got {0:?}",
        target
    );
    let QuantityExpr::Difference { left, right } = count else {
        panic!("sacrifice count must be a Difference, got {count:?}");
    };
    // CR 109.5: the LEFT per-player count is re-scoped to `ScopedPlayer` so
    // it reads the iterating player at the `resolve_ref` seam, not the
    // caster. A `You` LEFT operand is the regression: every player would cut
    // to the caster's count − min instead of their own.
    assert!(
        matches!(
            &**left,
            QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf)
                }
            } if tf.controller == Some(ControllerRef::ScopedPlayer)
        ),
        "LEFT count operand must be ObjectCount scoped to ScopedPlayer, got {left:?}"
    );
    // CR 107.1 + CR 608.2e: the RIGHT minimum keeps `You` — it builds its own
    // per-player context (`from_ability_with_controller(a, p.id)` + the
    // `obj.controller == p.id` gate). `ScopedPlayer` here would collapse to
    // the iterating player and zero the cross-player minimum.
    assert!(
        matches!(
            &**right,
            QuantityExpr::Ref {
                qty: QuantityRef::ControlledByEachPlayer {
                    aggregate: AggregateFunction::Min,
                    filter: TargetFilter::Typed(tf),
                    relation: PlayerRelation::All,
                }
            } if tf.controller == Some(ControllerRef::You)
        ),
        "RIGHT minimum operand must be ControlledByEachPlayer(Min) scoped to You, got {right:?}"
    );
}

/// Assert a `Difference { HandSize(ScopedPlayer), HandSize(AllPlayers Min) }`
/// discard link with `player_scope: All`.
fn assert_hand_discard_clause(def: &AbilityDefinition) {
    assert_eq!(def.player_scope, Some(PlayerFilter::All));
    assert_eq!(def.sub_link, SubAbilityLink::SequentialSibling);
    let Effect::Discard { target, count, .. } = &*def.effect else {
        panic!("expected Effect::Discard, got {:?}", def.effect);
    };
    assert_eq!(*target, TargetFilter::Controller);
    let QuantityExpr::Difference { left, right } = count else {
        panic!("discard count must be a Difference, got {count:?}");
    };
    assert!(matches!(
        &**left,
        QuantityExpr::Ref {
            qty: QuantityRef::HandSize {
                player: PlayerScope::ScopedPlayer
            }
        }
    ));
    assert!(matches!(
        &**right,
        QuantityExpr::Ref {
            qty: QuantityRef::HandSize {
                player: PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Min,
                    ..
                }
            }
        }
    ));
}

#[test]
fn balance_parses_to_three_link_equalization_chain() {
    // Arm B (sacrifice lands) + Arm C (discard cards, sacrifice creatures).
    let def = parse_effect_chain(
            "Each player chooses a number of lands they control equal to the number of lands controlled by the player who controls the fewest, then sacrifices the rest. Players discard cards and sacrifice creatures the same way.",
            AbilityKind::Spell,
        );
    // Link 1: sacrifice lands.
    assert_land_sacrifice_clause(&def);
    // Link 2: discard cards.
    let link2 = def.sub_ability.as_ref().expect("expected discard clause");
    assert_hand_discard_clause(link2);
    // Link 3: sacrifice creatures.
    let link3 = link2
        .sub_ability
        .as_ref()
        .expect("expected creature sacrifice clause");
    assert_eq!(link3.player_scope, Some(PlayerFilter::All));
    assert_eq!(link3.sub_link, SubAbilityLink::SequentialSibling);
    let Effect::Sacrifice { target, .. } = &*link3.effect else {
        panic!("link 3 must be Effect::Sacrifice, got {:?}", link3.effect);
    };
    assert!(matches!(
        target,
        TargetFilter::Typed(tf)
            if tf.controller == Some(ControllerRef::You)
            && tf.type_filters == vec![TypeFilter::Creature]
    ));
    // The chain ends after three links.
    assert!(link3.sub_ability.is_none(), "chain must be exactly 3 links");
}

#[test]
fn restore_balance_reversed_clause_order_parses() {
    // Restore Balance reverses the "the same way" clause order
    // (sacrifice creatures before discard cards) — the `alt()` over the
    // verb handles it for free.
    let def = parse_effect_chain(
            "Each player chooses a number of lands they control equal to the number of lands controlled by the player who controls the fewest, then sacrifices the rest. Players sacrifice creatures and discard cards the same way.",
            AbilityKind::Spell,
        );
    assert_land_sacrifice_clause(&def);
    let link2 = def.sub_ability.as_ref().expect("expected clause 2");
    // Reversed: clause 2 is the creature sacrifice.
    assert!(matches!(&*link2.effect, Effect::Sacrifice { .. }));
    let link3 = link2.sub_ability.as_ref().expect("expected clause 3");
    assert_hand_discard_clause(link3);
    assert!(link3.sub_ability.is_none());
}

#[test]
fn balancing_act_single_continuation_clause_parses() {
    // Balancing Act: "Each player" subject + a single "the same way" clause.
    let def = parse_effect_chain(
            "Each player chooses a number of permanents they control equal to the number of permanents controlled by the player who controls the fewest, then sacrifices the rest. Each player discards cards the same way.",
            AbilityKind::Spell,
        );
    // Link 1: sacrifice permanents.
    assert_eq!(def.player_scope, Some(PlayerFilter::All));
    assert!(matches!(&*def.effect, Effect::Sacrifice { .. }));
    // Link 2: the single discard continuation.
    let link2 = def.sub_ability.as_ref().expect("expected discard clause");
    assert_hand_discard_clause(link2);
    assert!(link2.sub_ability.is_none(), "chain must be exactly 2 links");
}

#[test]
fn non_balance_text_is_not_intercepted() {
    // The interceptor must not fire on unrelated "each player" text.
    assert!(
        parse_balance_equalization_ir(
            "Each player draws a card.",
            AbilityKind::Spell,
            &ParseContext::default(),
        )
        .is_none(),
        "interceptor must only match the Balance equalization shape"
    );
}

#[test]
fn balance_arm_b_rejects_non_equalization_quantity() {
    // CR 107.1b: Arm B must REQUIRE the equalization-shape quantity
    // (`ControlledByEachPlayer { aggregate: Min, .. }`) — a superficially
    // similar phrase whose inner quantity is unrelated (here: a hand-size
    // ref) must NOT be intercepted. Confirms Arm B verifies the structure
    // rather than discarding the parsed ref.
    assert!(
            parse_balance_equalization_ir(
                "Each player chooses a number of lands they control equal to the number of cards in their hand, then sacrifices the rest. Players discard cards and sacrifice creatures the same way.",
                AbilityKind::Spell,
                &ParseContext::default(),
            )
            .is_none(),
            "interceptor must reject inputs whose inner quantity is not the equalization shape"
        );
}

/// GitHub issue #1504 — Baleful Mastery: "an opponent draws a card" must not
/// require targeting an opponent at cast; opponent is chosen on resolution.
#[test]
fn baleful_mastery_opponent_draw_uses_choose_not_cast_target() {
    let text = "If the {1}{B} cost was paid, an opponent draws a card. Exile target creature or planeswalker.";
    let def = parse_effect_chain(text, AbilityKind::Spell);

    // Chain order: conditional opponent draw is the head; exile is sub_ability.
    assert!(
        matches!(
            def.effect.as_ref(),
            Effect::Choose {
                choice_type: ChoiceType::Opponent { .. },
                ..
            }
        ),
        "opponent draw must be Choose(Opponent), got {:?}",
        def.effect
    );
    assert!(
        matches!(
            def.condition,
            Some(AbilityCondition::AlternativeManaCostPaid)
        ),
        "draw must be gated on alternative mana cost payment, got {:?}",
        def.condition
    );
    let draw_effect = def
        .sub_ability
        .as_ref()
        .expect("Choose should chain to Draw");
    let Effect::Draw { target, .. } = draw_effect.effect.as_ref() else {
        panic!("expected Draw sub-ability, got {:?}", draw_effect.effect);
    };
    assert!(
        target.chosen_player_index() == Some(0),
        "Draw must target ChosenPlayer {{0}}, got {0:?}",
        target
    );
    let exile = draw_effect
        .sub_ability
        .as_ref()
        .expect("Draw should chain to exile");
    assert!(
        matches!(exile.effect.as_ref(), Effect::ChangeZone { .. }),
        "exile must be chained after draw, got {:?}",
        exile.effect
    );
}

#[test]
fn named_choice_keeps_enumerated_card_types_as_source_ordered_labels() {
    let canonical =
        try_parse_named_choice("choose artifact, creature, enchantment, instant, or sorcery");
    assert_eq!(
        canonical,
        Some(ChoiceType::Labeled {
            options: vec![
                "Artifact".to_string(),
                "Creature".to_string(),
                "Enchantment".to_string(),
                "Instant".to_string(),
                "Sorcery".to_string(),
            ],
        })
    );

    let reordered =
        try_parse_named_choice("choose sorcery, artifact, instant, creature, or enchantment");
    assert_eq!(
        reordered,
        Some(ChoiceType::Labeled {
            options: vec![
                "Sorcery".to_string(),
                "Artifact".to_string(),
                "Instant".to_string(),
                "Creature".to_string(),
                "Enchantment".to_string(),
            ],
        })
    );

    assert_eq!(
        try_parse_named_choice("choose a card type"),
        Some(ChoiceType::card_type())
    );
}

#[test]
fn named_choice_enumeration_does_not_misfire() {
    for choice in [
        "choose artifact, creature, or sorcery",
        "choose artifact, creature, enchantment, instant, or land",
        "choose artifact, creature, enchantment, instant, or planeswalker",
        "choose artifact, creature, enchantment, instant, or artifact",
        "choose artifact, creature, enchantment, instant, or mystery",
    ] {
        assert!(
            matches!(
                try_parse_named_choice(choice),
                Some(ChoiceType::Labeled { .. })
            ),
            "{choice:?} must retain the labeled-choice fallback"
        );
    }
    assert!(matches!(
        try_parse_named_choice("choose a creature type"),
        Some(ChoiceType::CreatureType { .. })
    ));
}

fn chain_effects(def: &AbilityDefinition) -> Vec<&Effect> {
    std::iter::successors(Some(def), |def| def.sub_ability.as_deref())
        .map(|def| def.effect.as_ref())
        .collect()
}

fn chain_shuffle_target(def: &AbilityDefinition) -> &TargetFilter {
    chain_effects(def)
        .into_iter()
        .find_map(|effect| match effect {
            Effect::Shuffle { target } => Some(target),
            _ => None,
        })
        .expect("chain carries a shuffle")
}

fn parse_card(
    oracle: &str,
    name: &str,
    keywords: &[&str],
    types: &[&str],
) -> crate::parser::oracle::ParsedAbilities {
    let owned = |items: &[&str]| {
        items
            .iter()
            .map(|item| item.to_string())
            .collect::<Vec<_>>()
    };
    crate::parser::oracle::parse_oracle_text(oracle, name, &owned(keywords), &owned(types), &[])
}

/// CR 608.2c + CR 701.24a: "that player shuffles" names the searched opponent.
#[test]
fn search_target_opponent_then_that_player_shuffles_names_the_declared_player() {
    let parsed = parse_card(
        "Search target opponent's library for a card and exile it face down. Then that player shuffles. You may play that card for as long as it remains exiled.",
        "Praetor's Grasp",
        &[],
        &["Sorcery"],
    );
    assert_eq!(chain_shuffle_target(&parsed.abilities[0]), &declared());
}

/// CR 608.2c + CR 701.24a: a trigger's "that player shuffles" names the searched opponent,
/// not the triggering player.
#[test]
fn trigger_search_then_that_player_shuffles_names_the_declared_player() {
    let parsed = parse_card(
        "Prowl {2}{B} (You may cast this for its prowl cost if you dealt combat damage to a player this turn with a Goblin or Rogue.)\nWhen this creature enters, if its prowl cost was paid, search target opponent's library for three cards and exile them. Then that player shuffles.",
        "Earwig Squad",
        &["Prowl"],
        &["Creature"],
    );
    let execute = parsed.triggers[0].execute.as_deref().expect("trigger body");
    assert_eq!(chain_shuffle_target(execute), &declared());
}

/// CR 608.2c: a search of a scoped player, not a declared target, keeps its shuffle on that player.
#[test]
fn scoped_player_search_then_shuffles_keeps_the_scoped_player() {
    let parsed = parse_card(
        "Players can't draw cards or gain life.\nAt the beginning of each player's draw step, that player loses 3 life, searches their library for a card, puts it into their hand, then shuffles.",
        "Mornsong Aria",
        &[],
        &["Enchantment"],
    );
    let execute = parsed.triggers[0].execute.as_deref().expect("trigger body");
    assert!(chain_effects(execute).into_iter().any(|effect| matches!(
        effect,
        Effect::SearchLibrary {
            target_player: Some(TargetFilter::ScopedPlayer),
            ..
        }
    )));
    assert_eq!(chain_shuffle_target(execute), &TargetFilter::ScopedPlayer);

    // CR 101.2 + CR 121.3 + CR 119.7: both halves of "can't draw cards or gain life".
    use crate::types::statics::{ProhibitionScope, StaticMode};
    let modes: Vec<_> = parsed.statics.iter().map(|s| &s.mode).collect();
    assert_eq!(
        modes,
        vec![
            &StaticMode::CantDraw {
                who: ProhibitionScope::AllPlayers
            },
            &StaticMode::CantGainLife,
        ]
    );
}

fn declared() -> TargetFilter {
    TargetFilter::DeclaredPlayer {
        group: ChosenGroupId::declared_player(0),
    }
}

fn card_effects(parsed: &crate::parser::oracle::ParsedAbilities) -> Vec<&Effect> {
    parsed
        .abilities
        .iter()
        .chain(parsed.triggers.iter().filter_map(|t| t.execute.as_deref()))
        .flat_map(chain_effects)
        .collect()
}

/// The player a `Draw`/`Discard`/`Shuffle`/`GainLife`/`LoseLife`/search/`Token` names.
fn player_field(effect: &Effect) -> Option<&TargetFilter> {
    match effect {
        Effect::Draw { target, .. }
        | Effect::Discard { target, .. }
        | Effect::Shuffle { target } => Some(target),
        Effect::GainLife { player, .. } => Some(player),
        Effect::LoseLife { target, .. } => target.as_ref(),
        Effect::SearchLibrary { target_player, .. } => target_player.as_ref(),
        Effect::Token { owner, .. } => Some(owner),
        _ => None,
    }
}

/// Player fields that surface a target slot of their own.
fn declared_player_fields(effects: &[&Effect]) -> usize {
    effects
        .iter()
        .filter_map(|e| player_field(e))
        .filter(|f| matches!(f, TargetFilter::Player | TargetFilter::Typed(_)))
        .count()
}

fn last_draw<'a>(effects: &[&'a Effect]) -> &'a TargetFilter {
    effects
        .iter()
        .rev()
        .find_map(|e| match e {
            Effect::Draw { target, .. } => Some(target),
            _ => None,
        })
        .expect("chain draws")
}

fn shuffle_target<'a>(effects: &[&'a Effect]) -> &'a TargetFilter {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::Shuffle { target } => Some(target),
            _ => None,
        })
        .expect("chain shuffles")
}

fn no_unimplemented(effects: &[&Effect]) -> bool {
    !effects
        .iter()
        .any(|e| matches!(e, Effect::Unimplemented { .. }))
}

/// CR 115.1 + CR 608.2c: the search declares the player once; "that player shuffles, then
/// draws" name that slot instead of cloning the filter into a second target.
#[test]
fn search_declared_player_carries_its_slot_to_shuffle_and_draw() {
    for (name, oracle, types) in [
        (
            "Unmoored Ego",
            "Choose a card name. Search target opponent's graveyard, hand, and library for up to four cards with that name and exile them. That player shuffles, then draws a card for each card exiled from their hand this way.",
            &["Sorcery"],
        ),
        (
            "Lost Legacy",
            "Choose a nonartifact, nonland card name. Search target player's graveyard, hand, and library for any number of cards with that name and exile them. That player shuffles, then draws a card for each card exiled from their hand this way.",
            &["Sorcery"],
        ),
        (
            "The Stone Brain",
            "{2}, {T}, Exile The Stone Brain: Choose a card name. Search target opponent's graveyard, hand, and library for up to four cards with that name and exile them. That player shuffles, then draws a card for each card exiled from their hand this way. Activate only as a sorcery.",
            &["Artifact"],
        ),
    ] {
        let parsed = parse_card(oracle, name, &[], types);
        let effects = card_effects(&parsed);
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::SearchLibrary {
                    target_player: Some(TargetFilter::Player | TargetFilter::Typed(_)),
                    ..
                }
            )),
            "{name}: declaring search present, got {effects:?}"
        );
        assert_eq!(shuffle_target(&effects), &declared(), "{name}");
        assert_eq!(last_draw(&effects), &declared(), "{name}");
        assert_eq!(declared_player_fields(&effects), 1, "{name}: {effects:?}");
    }
}

/// CR 115.1 + CR 701.24a: a declared "target player searches ... then shuffles" shuffles that slot.
#[test]
fn declared_player_search_shuffle_names_the_declared_player() {
    for (name, oracle, keywords, types) in [
        (
            "Fertilid's Favor",
            "Target player searches their library for a basic land card, puts it onto the battlefield tapped, then shuffles. Put two +1/+1 counters on up to one target artifact or creature.",
            &[][..],
            &["Instant"][..],
        ),
        (
            "Fertilid",
            "This creature enters with two +1/+1 counters on it.\n{1}{G}, Remove a +1/+1 counter from this creature: Target player searches their library for a basic land card, puts it onto the battlefield tapped, then shuffles.",
            &[][..],
            &["Creature"][..],
        ),
        (
            "Varragoth, Bloodsky Sire",
            "Deathtouch\nBoast — {1}{B}: Target player searches their library for a card, then shuffles and puts that card on top. (Activate only if this creature attacked this turn and only once each turn.)",
            &["Deathtouch"][..],
            &["Creature"][..],
        ),
    ] {
        let parsed = parse_card(oracle, name, keywords, types);
        let effects = card_effects(&parsed);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::SearchLibrary { .. })),
            "{name}: search present, got {effects:?}"
        );
        assert_eq!(shuffle_target(&effects), &declared(), "{name}");
    }
}

/// CR 111.2 + CR 115.1: the tokens go to the searched player's slot, not the caster.
#[test]
fn necromentia_tokens_belong_to_the_searched_player() {
    let parsed = parse_card(
        "Choose a card name other than a basic land card name. Search target opponent's graveyard, hand, and library for any number of cards with that name and exile them. That player shuffles, then creates a 2/2 black Zombie creature token for each card exiled from their hand this way.",
        "Necromentia",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::SearchLibrary { .. })));
    let owner = effects
        .iter()
        .find_map(|e| match e {
            Effect::Token { owner, .. } => Some(owner),
            _ => None,
        })
        .expect("chain creates tokens");
    assert_eq!(owner, &declared());
}

/// CR 115.1 + CR 701.23a: a carried declared player that searches its own library is the
/// declared target's controller reference, the form `searcher_is_library_owner` accepts.
#[test]
fn restorative_technique_declared_player_searches_and_shuffles_its_own_library() {
    let parsed = parse_card(
        "Target player gains 2 life, then searches their library for a basic land card, puts it onto the battlefield tapped, then shuffles. Put a +1/+1 counter on up to one target creature.",
        "Restorative Technique",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(matches!(
        effects[0],
        Effect::GainLife {
            player: TargetFilter::Player,
            ..
        }
    ));
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::SearchLibrary {
            target_player: Some(TargetFilter::DeclaredPlayer { .. }),
            ..
        }
    )));
    assert_eq!(shuffle_target(&effects), &declared());
    assert_eq!(declared_player_fields(&effects), 1, "{effects:?}");
}

/// CR 608.2c: "gains life" after a declared player gains life names that player; a declaring
/// effect with no player filter (Devour Flesh's sacrifice) keeps the `ParentTarget` read.
#[test]
fn declared_player_gains_life_continuation_names_the_declared_player() {
    for (name, oracle, expected) in [
        (
            "Life Burst",
            "Target player gains 4 life, then gains 4 life for each card named Life Burst in each graveyard.",
            declared(),
        ),
        (
            "Devour Flesh",
            "Target player sacrifices a creature of their choice, then gains life equal to that creature's toughness.",
            TargetFilter::ParentTarget,
        ),
    ] {
        let parsed = parse_card(oracle, name, &[], &["Instant"]);
        let effects = card_effects(&parsed);
        let gains: Vec<&TargetFilter> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::GainLife { player, .. } => Some(player),
                _ => None,
            })
            .collect();
        assert!(!gains.is_empty(), "{name}: {effects:?}");
        assert_eq!(
            *gains.last().unwrap(),
            &expected,
            "{name}: {effects:?}"
        );
    }
}

/// CR 608.2c + CR 115.1: after a reflexive "choose a card from it" the node's own targets are the
/// chosen card, so "that player ... then draws/discards" names the declared player's slot.
#[test]
fn reflexive_choice_continuation_names_the_declared_player() {
    for (name, oracle, keywords, types) in [
        (
            "Oildeep Gearhulk",
            "Lifelink, ward {1}\nWhen this creature enters, look at target player's hand. You may choose a card from it. If you do, that player discards that card, then draws a card.",
            &["Lifelink"][..],
            &["Artifact", "Creature"][..],
        ),
        (
            "Revealing Eye",
            "Menace\nWhen this creature transforms into Revealing Eye, target opponent reveals their hand. You may choose a nonland card from it. If you do, that player discards that card, then draws a card.",
            &["Menace"][..],
            &["Creature"][..],
        ),
        (
            "Salt Vampire",
            "Lifelink\nWhen this creature enters, look at target opponent's hand. You may choose a nonland card from it. If you do, that player exiles that card, then draws a card.",
            &["Lifelink"][..],
            &["Creature"][..],
        ),
        (
            "Memory Worm",
            "Paradox — Whenever you cast a spell from anywhere other than your hand, this creature deals 2 damage to target player. That player discards a card, then draws a card. Put a +1/+1 counter on this creature.",
            &[][..],
            &["Creature"][..],
        ),
    ] {
        let parsed = parse_card(oracle, name, keywords, types);
        let effects = card_effects(&parsed);
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::RevealHand { .. } | Effect::DealDamage { .. }
            )),
            "{name}: declaring node present, got {effects:?}"
        );
        assert!(no_unimplemented(&effects), "{name}: {effects:?}");
        assert_eq!(last_draw(&effects), &declared(), "{name}: {effects:?}");
        if name != "Memory Worm" {
            let chosen_card = effects
                .iter()
                .find_map(|e| match e {
                    Effect::DiscardCard { target, .. } | Effect::ChangeZone { target, .. }
                        if *target == TargetFilter::ParentTarget =>
                    {
                        Some(target)
                    }
                    _ => None,
                })
                .expect("the chosen-card node keeps ParentTarget");
            assert_eq!(chosen_card, &TargetFilter::ParentTarget);
        }
    }
}

/// CR 608.2c: Tourach's Canticle's second discard is the revealed opponent's, not the caster's.
#[test]
fn tourachs_canticle_second_discard_names_the_declared_player() {
    let parsed = parse_card(
        "Target opponent reveals their hand. You choose a card from it. That player discards that card, then discards a card at random.",
        "Tourach's Canticle",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::RevealHand { .. })));
    assert!(no_unimplemented(&effects), "{effects:?}");
    let discard = effects
        .iter()
        .rev()
        .find_map(|e| match e {
            Effect::Discard { target, .. } => Some(target),
            _ => None,
        })
        .expect("chain discards at random");
    assert_eq!(discard, &declared());
}

/// CR 608.2c: Vendilion Clique's chain is coverage-red by design; only its `Draw` is asserted.
#[test]
fn vendilion_clique_draw_names_the_declared_player() {
    let parsed = parse_card(
        "Flash\nFlying\nWhen Vendilion Clique enters, look at target player's hand. You may choose a nonland card from it. If you do, that player reveals the chosen card, puts it on the bottom of their library, then draws a card.",
        "Vendilion Clique",
        &["Flash", "Flying"],
        &["Creature"],
    );
    let effects = card_effects(&parsed);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::RevealHand { .. })));
    assert_eq!(last_draw(&effects), &declared());
}

/// CR 608.2c: an anaphor that names an event player, and no declaring clause, keeps that
/// player for the continuation.
#[test]
fn event_player_anaphor_continuation_keeps_its_own_reference() {
    for (name, oracle, keywords, types, expected) in [
        (
            "Barbed Shocker",
            "Trample, haste\nWhenever this creature deals damage to a player, that player discards all the cards in their hand, then draws that many cards.",
            &["Trample", "Haste"][..],
            &["Creature"][..],
            TargetFilter::TriggeringPlayer,
        ),
        (
            "Robber Fly",
            "Flying\nWhenever this creature becomes blocked, defending player discards all the cards in their hand, then draws that many cards.",
            &["Flying"][..],
            &["Creature"][..],
            TargetFilter::DefendingPlayer { reading: AttackRelationReading::Current },
        ),
    ] {
        let parsed = parse_card(oracle, name, keywords, types);
        let effects = card_effects(&parsed);
        assert!(
            effects.iter().any(|e| matches!(e, Effect::Discard { .. })),
            "{name}: {effects:?}"
        );
        assert_eq!(last_draw(&effects), &expected, "{name}: {effects:?}");
    }
}

/// CR 603.2 + CR 608.2c: the searching opponent, not the trigger's controller, loses the life.
#[test]
fn ob_nixilis_life_loss_names_the_searching_player() {
    let parsed = parse_card(
        "Flying, trample\nWhenever an opponent searches their library, that player sacrifices a creature of their choice and loses 10 life.\nWhenever another creature dies, put a +1/+1 counter on Ob Nixilis.",
        "Ob Nixilis, Unshackled",
        &["Flying", "Trample"],
        &["Creature"],
    );
    let effects = card_effects(&parsed);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::Sacrifice { .. })));
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::LoseLife {
            target: Some(TargetFilter::TriggeringPlayer),
            ..
        }
    )));
}

/// CR 608.2c: "that player" names the printed subject, not a player an earlier clause declared,
/// when the continuation's own subject is a different anaphor. Constructed text.
#[test]
fn a_different_anaphor_subject_does_not_take_the_declared_player() {
    let parsed = parse_card(
        "Target player draws a card. Defending player discards a card, then draws a card.",
        "Synthetic",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(matches!(
        effects[0],
        Effect::Draw {
            target: TargetFilter::Player,
            ..
        }
    ));
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Discard {
            target: TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current
            },
            ..
        }
    )));
    assert_eq!(
        last_draw(&effects),
        &TargetFilter::DefendingPlayer {
            reading: AttackRelationReading::Current
        }
    );
}

/// CR 608.2c: a continuation after an instead-body keeps the `ParentTarget` the Declared
/// carry supplies; Careful Consideration's declared player has no reflexive choice in between.
#[test]
fn careful_consideration_instead_body_keeps_parent_target() {
    let parsed = parse_card(
        "Target player draws four cards, then discards three cards. If you cast this spell during your main phase, instead that player draws four cards, then discards two cards.",
        "Careful Consideration",
        &[],
        &["Instant"],
    );
    let effects = card_effects(&parsed);
    assert!(matches!(
        effects[0],
        Effect::Draw {
            target: TargetFilter::Player,
            ..
        }
    ));
    let last_discard = effects
        .iter()
        .rev()
        .find_map(|e| match e {
            Effect::Discard { target, .. } => Some(target),
            _ => None,
        })
        .expect("chain discards");
    assert_eq!(last_discard, &TargetFilter::ParentTarget);
}

/// CR 608.2c: the carry changes nothing for chains that never declared a searched player.
#[test]
fn player_reference_controls_keep_their_lowering() {
    let stone = parse_card(
        "If a creature an opponent controls would die, exile it instead.\n{2}, {T}, Sacrifice Stone of Erech: Exile target player's graveyard. Draw a card.",
        "Stone of Erech",
        &[],
        &["Artifact"],
    );
    let stone_effects = card_effects(&stone);
    assert!(stone_effects
        .iter()
        .any(|e| matches!(e, Effect::ChangeZoneAll { .. })));
    assert_eq!(last_draw(&stone_effects), &TargetFilter::Controller);

    let looter = parse_card(
        "{T}: Target player draws a card, then discards a card.",
        "Cephalid Looter",
        &[],
        &["Creature"],
    );
    let looter_effects = card_effects(&looter);
    assert!(matches!(
        looter_effects[0],
        Effect::Draw {
            target: TargetFilter::Player,
            ..
        }
    ));
    assert!(looter_effects.iter().any(|e| matches!(
        e,
        Effect::Discard {
            target: TargetFilter::DeclaredPlayer { .. },
            ..
        }
    )));

    let knowledge = parse_card(
        "Prowl {3}{U} (You may cast this for its prowl cost if you dealt combat damage to a player this turn with a Rogue.)\nSearch target opponent's library for an instant or sorcery card. You may cast that card without paying its mana cost. Then that player shuffles.",
        "Knowledge Exploitation",
        &["Prowl"],
        &["Kindred", "Sorcery"],
    );
    assert_eq!(shuffle_target(&card_effects(&knowledge)), &declared());

    let betrayal = parse_card(
        "Exile all opponents' graveyards. You may cast spells from among those cards this turn, and mana of any type can be spent to cast them. At the beginning of the next end step, if any of those cards remain exiled, return them to their owners' graveyards.\nExile Mnemonic Betrayal.",
        "Mnemonic Betrayal",
        &[],
        &["Sorcery"],
    );
    let betrayal_effects = card_effects(&betrayal);
    assert!(betrayal_effects.iter().any(|e| matches!(
        e,
        Effect::ChangeZoneAll {
            target: TargetFilter::Typed(_),
            ..
        }
    )));
    assert!(!betrayal_effects.iter().any(|e| matches!(
        e,
        Effect::ChangeZoneAll {
            target: TargetFilter::ParentTargetSlot { .. },
            ..
        }
    )));
}

/// CR 608.2c + CR 115.1: "that player" names the declaring clause whatever target slot it
/// occupies, so a player declared after an object target is not read through slot 0 (the creature).
#[test]
fn player_declared_after_an_object_target_names_the_declared_player() {
    let parsed = parse_card(
        "Destroy target creature. This spell deals 2 damage to target player. That player discards a card, then draws a card.",
        "Object First Anaphor",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::DealDamage {
                target: TargetFilter::Player,
                ..
            }
        )),
        "player declaration reached: {effects:?}"
    );
    assert!(no_unimplemented(&effects), "{effects:?}");
    assert_eq!(last_draw(&effects), &declared(), "{effects:?}");
}

/// CR 608.2c: a search-declared player after an object target is likewise named, not slot-read.
#[test]
fn search_declared_player_after_an_object_target_names_the_declared_player() {
    let parsed = parse_card(
        "Destroy target creature. Search target opponent's library for a card and exile it. That player shuffles.",
        "Object First Search",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::SearchLibrary {
                target_player: Some(_),
                ..
            }
        )),
        "declaring search reached: {effects:?}"
    );
    assert_eq!(shuffle_target(&effects), &declared(), "{effects:?}");
}

/// CR 115.1 + CR 601.2c: a non-targeting earlier clause (Sacrifice) declares nothing, so the
/// declared player is the only one named.
#[test]
fn player_declared_after_a_non_targeting_clause_names_the_declared_player() {
    let parsed = parse_card(
        "You sacrifice a creature. Target player gains 2 life. That player discards a card, then draws a card.",
        "Sacrifice First Anaphor",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(no_unimplemented(&effects), "{effects:?}");
    assert_eq!(last_draw(&effects), &declared(), "{effects:?}");
    assert_eq!(declared_player_fields(&effects), 1, "{effects:?}");
}

/// CR 115.1 + CR 601.2c: the same holds when the declaring clause is a search.
#[test]
fn search_declared_player_after_a_non_targeting_clause_names_the_declared_player() {
    let parsed = parse_card(
        "Sacrifice a creature. Target opponent searches their library for a card and exiles it. That player shuffles.",
        "Sacrifice First Search",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::SearchLibrary {
                target_player: Some(_),
                ..
            }
        )),
        "declaring search reached: {effects:?}"
    );
    assert_eq!(shuffle_target(&effects), &declared(), "{effects:?}");
    assert_eq!(declared_player_fields(&effects), 1, "{effects:?}");
}

/// Control: the same anaphor shape with the player declared first names the declared player.
#[test]
fn player_declared_first_names_the_declared_player() {
    let parsed = parse_card(
        "Target player gains 2 life. That player discards a card, then draws a card.",
        "Player First Anaphor",
        &[],
        &["Sorcery"],
    );
    let effects = card_effects(&parsed);
    assert!(no_unimplemented(&effects), "{effects:?}");
    assert_eq!(last_draw(&effects), &declared(), "{effects:?}");
    assert_eq!(declared_player_fields(&effects), 1, "{effects:?}");
}

/// Every `DeclaredPlayer` group and every declaring-node tag in `value`, counted per group id.
fn declared_player_groups(
    value: &serde_json::Value,
    reads: &mut std::collections::BTreeMap<u64, usize>,
    tags: &mut std::collections::BTreeMap<u64, usize>,
) {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("type").and_then(|t| t.as_str()) == Some("DeclaredPlayer") {
                *reads.entry(map["group"].as_u64().unwrap()).or_default() += 1;
            }
            if let Some(group) = map.get("declares_chosen_group").and_then(|g| g.as_u64()) {
                if ChosenGroupId(group as u32).is_declared_player() {
                    *tags.entry(group).or_default() += 1;
                }
            }
            map.values()
                .for_each(|v| declared_player_groups(v, reads, tags));
        }
        serde_json::Value::Array(items) => items
            .iter()
            .for_each(|v| declared_player_groups(v, reads, tags)),
        _ => {}
    }
}

/// CR 608.2c + CR 115.1: each ability's `DeclaredPlayer` reads name groups that exactly one
/// tagged declaring node carries, modal modes and reflexive, search and else-branch shapes included.
#[test]
fn declared_player_reads_name_exactly_one_tagged_declaration() {
    let mut reads_seen = 0;
    for (name, types, oracle) in [
        ("Unmoored Ego", &["Sorcery"][..], "Choose a card name. Search target opponent's graveyard, hand, and library for up to four cards with that name and exile them. That player shuffles, then draws a card for each card exiled from their hand this way."),
        ("Fertilid's Favor", &["Instant"][..], "Target player searches their library for a basic land card, puts it onto the battlefield tapped, then shuffles. Put two +1/+1 counters on up to one target artifact or creature."),
        ("Chain of Smog", &["Sorcery"], "Target player discards two cards. That player may copy this spell and may choose a new target for that copy."),
        ("The Ancient One", &["Creature"], "Descend 8 — The Ancient One can't attack or block unless there are eight or more permanent cards in your graveyard.\n{2}{U}{B}: Draw a card, then discard a card. When you discard a card this way, target player mills cards equal to its mana value."),
        ("Shadrix Silverquill", &["Creature"], "Flying, double strike\nAt the beginning of combat on your turn, you may choose two. Each mode must target a different player.\n• Target player creates a 2/1 white and black Inkling creature token with flying.\n• Target player draws a card and loses 1 life.\n• Target player puts a +1/+1 counter on each creature they control."),
        ("Browbeat", &["Sorcery"], "Any player may have Browbeat deal 5 damage to them. If no one does, target player draws three cards."),
        ("Praetor's Grasp", &["Sorcery"], "Search target opponent's library for a card and exile it face down. Then that player shuffles. You may play that card for as long as it remains exiled."),
        ("Oildeep Gearhulk", &["Artifact", "Creature"], "Lifelink, ward {1}\nWhen this creature enters, look at target player's hand. You may choose a card from it. If you do, that player discards that card, then draws a card."),
        ("Careful Consideration", &["Instant"], "Target player draws four cards, then discards three cards. If you cast this spell during your main phase, instead that player draws four cards, then discards two cards."),
        ("Restorative Technique", &["Sorcery"], "Target player gains 2 life, then searches their library for a basic land card, puts it onto the battlefield tapped, then shuffles. Put a +1/+1 counter on up to one target creature."),
        ("Eternal Dominion", &["Sorcery"], "Search target opponent's library for an artifact, creature, enchantment, or land card. Put that card onto the battlefield under your control. Then that player shuffles.\nEpic (For the rest of the game, you can't cast spells. At the beginning of each of your upkeeps, copy this spell except for its epic ability. You may choose a new target for the copy.)"),
        ("Necromentia", &["Sorcery"], "Choose a card name other than a basic land card name. Search target opponent's graveyard, hand, and library for any number of cards with that name and exile them. That player shuffles, then creates a 2/2 black Zombie creature token for each card exiled from their hand this way."),
        ("Vendilion Clique", &["Creature"], "Flash\nFlying\nWhen Vendilion Clique enters, look at target player's hand. You may choose a nonland card from it. If you do, that player reveals the chosen card, puts it on the bottom of their library, then draws a card."),
        ("Book Burning", &["Sorcery"], "Any player may have Book Burning deal 6 damage to them. If no one does, target player mills six cards."),
        ("Revealing Eye", &["Creature"], "Menace\nWhen this creature transforms into Revealing Eye, target opponent reveals their hand. You may choose a nonland card from it. If you do, that player discards that card, then draws a card."),
        ("Salt Vampire", &["Creature"], "Lifelink\nWhen this creature enters, look at target opponent's hand. You may choose a nonland card from it. If you do, that player exiles that card, then draws a card."),
        ("Kitesail Freebooter", &["Creature"], "Flying\nWhen this creature enters, target opponent reveals their hand. You choose a noncreature, nonland card from it. Exile that card until this creature leaves the battlefield."),
        ("Ghost-Lit Stalker", &["Creature"], "{4}{B}, {T}: Target player discards two cards. Activate only as a sorcery.\nChannel — {5}{B}{B}, Discard this card: Target player discards four cards. Activate only as a sorcery."),
        ("Undercity Plunder", &["Sorcery"], "Target opponent discards a card. Then they may discard an additional card. If they don't, conjure a duplicate of a random card from their library into your hand. It perpetually gains \"You may spend mana as though it were mana of any color to cast this spell.\""),
    ] {
        let parsed = serde_json::to_value(parse_card(oracle, name, &[], types)).unwrap();
        for key in ["abilities", "triggers"] {
            for (index, root) in parsed[key].as_array().unwrap().iter().enumerate() {
                let (mut reads, mut tags) = Default::default();
                declared_player_groups(root, &mut reads, &mut tags);
                reads_seen += reads.len();
                for group in reads.keys() {
                    assert_eq!(tags.get(group), Some(&1), "{name} {key}[{index}] group {group}");
                }
                assert!(tags.values().all(|&count| count == 1), "{name} {key}[{index}]: {tags:?}");
            }
        }
    }
    assert!(
        reads_seen >= 10,
        "the class texts reach DeclaredPlayer readers"
    );
}

/// CR 608.2c: a declaring effect with no player filter keeps its `ParentTarget` read instead of
/// taking a declaration.
#[test]
fn declared_player_reference_is_refused_where_the_declaration_cannot_be_tagged() {
    let parsed = serde_json::to_value(parse_card(
        "Target player sacrifices a creature of their choice, then gains life equal to that creature's toughness.",
        "Devour Flesh",
        &[],
        &["Instant"],
    ))
    .unwrap();
    let (mut reads, mut tags) = Default::default();
    declared_player_groups(&parsed, &mut reads, &mut tags);
    assert!(reads.is_empty(), "{reads:?}");
}

/// CR 608.2c + CR 608.2d: a bare "they" after a declared player reads that player's group, as
/// reader and as the "may" actor.
#[test]
fn a_they_after_a_declared_player_reads_the_declaring_clause() {
    let parsed = serde_json::to_value(parse_card(
        "Target opponent discards a card. Then they may discard an additional card.",
        "Row",
        &[],
        &["Sorcery"],
    ))
    .unwrap();
    let declaring = &parsed["abilities"][0];
    let reader = &declaring["sub_ability"];
    let group = &declaring["declares_chosen_group"];
    assert!(group.is_u64(), "the declaring clause is tagged");
    for slot in [&reader["effect"]["target"], &reader["optional_player"]] {
        assert_eq!(slot["type"], "DeclaredPlayer");
        assert_eq!(&slot["group"], group);
    }
}

/// CR 608.2d: a "may" reading a chosen-clause declaration reads the chosen player's group, as
/// reader and as the "may" actor.
#[test]
fn a_they_may_reading_a_chosen_clause_declaration_names_the_chosen_player_as_actor() {
    let parsed = serde_json::to_value(parse_card(
        "Choose target player. They may discard up to X cards. Then they draw a card for each card discarded this way.",
        "Mode",
        &[],
        &["Sorcery"],
    ))
    .unwrap();
    let declaring = &parsed["abilities"][0];
    let reader = &declaring["sub_ability"];
    for slot in [&reader["effect"]["target"], &reader["optional_player"]] {
        assert_eq!(slot["type"], "DeclaredPlayer");
        assert_eq!(slot["group"], declaring["declares_chosen_group"]);
    }
    assert!(reader["optional"].as_bool().unwrap());
}

/// CR 608.2c: a bare "they" names one declared player only when the clause before it announces
/// exactly one; two target players ("Parker Luck") and "any other target" (Screaming Nemesis) leave
/// "they" unlinked.
#[test]
fn a_they_after_a_plural_or_any_target_declaration_is_not_a_declared_player_reader() {
    // (linked `DeclaredPlayer` reads, `ParentTargetController` fallbacks)
    let counts = |name: &str, types: &[&str], oracle: &str| {
        let parsed = serde_json::to_value(parse_card(oracle, name, &[], types)).unwrap();
        let (mut reads, mut tags) = Default::default();
        declared_player_groups(&parsed, &mut reads, &mut tags);
        (
            reads.values().sum::<usize>(),
            parsed.to_string().matches("ParentTargetController").count(),
        )
    };
    let (reach_reads, _) = counts(
        "Reach Guard",
        &["Sorcery"],
        "Target player gains 2 life. They draw a card.",
    );
    assert!(
        reach_reads > 0,
        "one declared player: the they-reader is linked"
    );
    // An unlinked "they" parses to `ParentTargetController`, not a `DeclaredPlayer` read.
    let (reads, ptc) = counts(
        "Parker Luck",
        &["Enchantment"],
        "At the beginning of your end step, two target players each reveal the top card of their library. They each lose life equal to the mana value of the card revealed by the other player. Then they each put the card they revealed into their hand.",
    );
    assert_eq!(reads + ptc, 0);
    let (reads, ptc) = counts(
        "Screaming Nemesis",
        &["Creature"],
        "Haste\nWhenever this creature is dealt damage, it deals that much damage to any other target. If a player is dealt damage this way, they can't gain life for the rest of the game.",
    );
    assert_eq!(reads + ptc, 0);
}

/// CR 608.2c + CR 115.1: a player-declaring clause carries its tag whether or not a later clause
/// reads it; the runtime keys "this node declares its own player" on the tag alone.
#[test]
fn every_player_declaring_clause_carries_a_distinct_tag() {
    let parsed = serde_json::to_value(parse_card(
        "Target player draws a card. Target opponent loses 2 life.",
        "Two Slots",
        &[],
        &["Sorcery"],
    ))
    .unwrap();
    let (mut reads, mut tags) = Default::default();
    declared_player_groups(&parsed, &mut reads, &mut tags);
    assert!(reads.is_empty());
    assert_eq!(tags.len(), 2, "{tags:?}");
}

const DRIFTER_TEXT: &str = "Flying\nYou may look at the top card of your library any time.\nAt the beginning of each combat, you may reveal the top card of your library. If you reveal a creature card this way, this creature becomes a copy of that card until end of turn, except it has flying.";

const WATCH_TEXT: &str = "{T}: Add {C}.\n{2}, {T}: Scry 1, then you may reveal the top card of your library. If a basic land card is revealed this way, put it onto the battlefield tapped. Activate only if an opponent controls at least two more lands than you.";

const PLANE_TEXT: &str = "When you planeswalk to The Maelstrom and at the beginning of your upkeep, you may reveal the top card of your library. If a permanent card is revealed this way, you may put it onto the battlefield. If you revealed a card but didn't put it onto the battlefield, put it on the bottom of your library.\nWhenever chaos ensues, return target permanent card from your graveyard to the battlefield.";

const FISH_TEXT: &str = "(Gain the next level as a sorcery to add its ability.)\nAt the beginning of your upkeep, look at the top card of your library. You may reveal it if it's a land card. Create a 1/1 blue Fish creature token if you revealed it this way. Then draw a card.\n{G}{U}: Level 2\nIf you would create a Fish token, create a 3/3 blue Shark creature token instead.\n{2}{G}{U}: Level 3\nIf you would create a Shark token, create an 8/8 blue Octopus creature token instead.";

#[test]
fn passive_reveal_binding_watchtower_uses_the_adjacent_object() {
    let parsed = parse_card(WATCH_TEXT, "Isolated Watchtower", &[], &["Land"]);
    let scry = &parsed.abilities[1];
    let reveal = scry.sub_ability.as_deref().expect("reveal after scry");
    assert!(matches!(
        reveal.effect.as_ref(),
        Effect::RevealTop {
            count: 1,
            player: TargetFilter::Controller
        }
    ));
    let put = reveal.sub_ability.as_deref().expect("move after reveal");
    assert!(matches!(
        put.effect.as_ref(),
        Effect::ChangeZone {
            target: TargetFilter::ParentTarget,
            ..
        }
    ));
    assert_eq!(
        put.condition,
        Some(AbilityCondition::TargetMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Land],
                controller: None,
                properties: vec![FilterProp::HasSupertype {
                    value: Supertype::Basic
                }],
            }),
            subject: ObjectScope::Target,
            subject_slot: None,
            use_lki: false,
        })
    );
}

fn assert_reveal_ledger_transform(
    name: &str,
    text: &str,
    keywords: &[&str],
    card_types: Vec<CoreType>,
    additional_filter: Option<FilterProp>,
) {
    let parsed = parse_card(text, name, keywords, &["Creature"]);
    let look = parsed
        .triggers
        .iter()
        .filter_map(|t| t.execute.as_deref())
        .find(|root| matches!(root.effect.as_ref(), Effect::Dig { .. }))
        .expect("upkeep look");
    let reveal = look.sub_ability.as_deref().expect("reveal after look");
    assert!(reveal.optional && matches!(reveal.effect.as_ref(), Effect::Reveal { .. }));
    let transform = reveal
        .sub_ability
        .as_deref()
        .expect("transform after reveal");
    assert!(matches!(
        transform.effect.as_ref(),
        Effect::Transform { .. }
    ));
    assert_eq!(
        transform.condition,
        Some(AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            subtype_filter: None,
        }),
        "{name}"
    );
}

#[test]
fn passive_reveal_binding_runo_uses_the_ledger_with_mana_value() {
    assert_reveal_ledger_transform(
        "Runo Stromkirk",
        "Flying\nWhen Runo enters, put up to one target creature card from your graveyard on top of your library.\nAt the beginning of your upkeep, look at the top card of your library. You may reveal that card. If a creature card with mana value 6 or greater is revealed this way, transform Runo.",
        &["Flying"],
        vec![CoreType::Creature],
        Some(FilterProp::Cmc { comparator: Comparator::GE, value: QuantityExpr::Fixed { value: 6 } }),
    );
}

#[test]
fn passive_reveal_binding_delver_uses_the_ledger_with_both_types() {
    assert_reveal_ledger_transform(
        "Delver of Secrets",
        "At the beginning of your upkeep, look at the top card of your library. You may reveal that card. If an instant or sorcery card is revealed this way, transform this creature.",
        &[],
        vec![CoreType::Instant, CoreType::Sorcery],
        None,
    );
}

#[test]
fn single_top_reveal_guards_bind_the_immediate_result() {
    let cases = [
        (
            "Vesuvan Drifter",
            "Creature",
            DRIFTER_TEXT,
            TypeFilter::Creature,
        ),
        ("Isolated Watchtower", "Land", WATCH_TEXT, TypeFilter::Land),
        ("The Maelstrom", "Plane", PLANE_TEXT, TypeFilter::Permanent),
    ];
    for (name, kind, text, expected) in cases {
        let keywords: &[&str] = if kind == "Creature" { &["Flying"] } else { &[] };
        let parsed = parse_card(text, name, keywords, &[kind]);
        let mut found = 0;
        for root in parsed
            .abilities
            .iter()
            .chain(parsed.triggers.iter().filter_map(|t| t.execute.as_deref()))
        {
            assert!(
                !crate::parser::oracle::has_unimplemented(root),
                "{name}: {root:?}"
            );
            for node in std::iter::successors(Some(root), |a| a.sub_ability.as_deref()) {
                if !matches!(node.effect.as_ref(), Effect::RevealTop { count: 1, .. }) {
                    continue;
                }
                found += 1;
                assert!(node.optional);
                let consumer = node.sub_ability.as_deref().unwrap();
                let Some(AbilityCondition::TargetMatchesFilter {
                    filter: TargetFilter::Typed(filter),
                    subject: ObjectScope::Target,
                    use_lki: false,
                    subject_slot: None,
                }) = &consumer.condition
                else {
                    panic!("{name}: {consumer:?}");
                };
                assert!(filter.type_filters.contains(&expected), "{filter:?}");
                if expected == TypeFilter::Land {
                    assert!(filter.properties.contains(&FilterProp::HasSupertype {
                        value: Supertype::Basic
                    }));
                }
                assert_eq!(consumer.optional, kind == "Plane", "{name}");
                match consumer.effect.as_ref() {
                    Effect::BecomeCopy { .. } => assert_eq!(expected, TypeFilter::Creature),
                    Effect::ChangeZone {
                        target: TargetFilter::ParentTarget,
                        ..
                    } => assert_ne!(expected, TypeFilter::Creature),
                    other => panic!("{name}: {other:?}"),
                }
            }
        }
        assert_eq!(found, if kind == "Plane" { 2 } else { 1 }, "{name}");
    }
}

#[test]
fn single_top_reveal_distinguishes_look_offer_and_performance() {
    let parsed = crate::parser::oracle::parse_oracle_text(
        FISH_TEXT,
        "Fisher's Talent",
        &[],
        &["Enchantment".into()],
        &["Class".into()],
    );
    let look = parsed.triggers[0].execute.as_deref().unwrap();
    assert!(!crate::parser::oracle::has_unimplemented(look), "{look:?}");
    assert!(effect_is_bare_private_peek(&look.effect));
    let reveal = look.sub_ability.as_deref().unwrap();
    assert!(
        reveal.optional && matches!(reveal.effect.as_ref(), Effect::RevealTop { count: 1, .. })
    );
    assert!(
        matches!(&reveal.condition, Some(AbilityCondition::RevealedHasCardType { card_types, .. }) if card_types == &[CoreType::Land]),
        "{:?}",
        reveal.condition
    );
    let token = reveal.sub_ability.as_deref().unwrap();
    assert!(matches!(token.effect.as_ref(), Effect::Token { .. }));
    assert!(
        token
            .condition
            .as_ref()
            .is_some_and(AbilityCondition::is_optional_effect_performed),
        "{token:?}"
    );
    let draw = token.sub_ability.as_deref().unwrap();
    assert!(matches!(draw.effect.as_ref(), Effect::Draw { .. }) && draw.condition.is_none());
}

// SHAPE — CR 608.2c + CR 201.2a: only the first instruction after
// disclosure tests the chosen name, including when it starts a compound.
#[test]
fn chosen_name_reveal_gates_counter_and_search_once() {
    let denied = parse_card("Choose a card name, then target spell's controller reveals their hand. If a card with the chosen name is revealed this way, counter that spell.", "Denied!", &[], &["Instant"]);
    let isperia = parse_card("Flying\nWhenever Isperia deals combat damage to a player, choose a card name. That player reveals their hand. If a card with the chosen name is revealed this way, search your library for a creature card with flying, reveal it, put it into your hand, then shuffle.", "Isperia the Inscrutable", &["Flying"], &["Creature"]);
    let trigger = &isperia.triggers[0];
    assert!(trigger.condition.is_none());
    for (parsed, root, target) in [
        (
            &denied,
            &denied.abilities[0],
            TargetFilter::ParentTargetController,
        ),
        (
            &isperia,
            trigger.execute.as_deref().unwrap(),
            TargetFilter::TriggeringPlayer,
        ),
    ] {
        let nodes: Vec<_> =
            std::iter::successors(Some(root), |a| a.sub_ability.as_deref()).collect();
        assert!(matches!(
            &*root.effect,
            Effect::Choose {
                choice_type: ChoiceType::CardName { .. },
                persist: true,
                ..
            }
        ));
        let reveal = nodes
            .iter()
            .position(|a| {
                crate::types::ability::whole_hand_reveal_target(&a.effect) == Some(&target)
            })
            .unwrap();
        let gated = nodes[reveal + 1];
        assert!(
            matches!(&gated.condition, Some(AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref { qty: QuantityRef::FilteredTrackedSetSize { filter, caused_by: None, destination: None } },
            comparator: Comparator::GE, rhs: QuantityExpr::Fixed {value: 1},
        }) if crate::types::ability::is_card_with_chosen_name(filter)),
            "{root:#?}"
        );
        assert_eq!(nodes.iter().filter(|a| a.condition.is_some()).count(), 1);
        assert!(
            parsed.parse_warnings.is_empty(),
            "{:?}",
            parsed.parse_warnings
        );
        if target == TargetFilter::ParentTargetController {
            assert_eq!(nodes.len(), 4);
            assert!(matches!(
                *nodes[1].effect,
                Effect::TargetOnly {
                    target: TargetFilter::StackSpell
                }
            ));
            assert!(nodes[1].declares_chosen_group.is_some());
            assert_eq!(
                nodes
                    .iter()
                    .filter(|a| a.declares_chosen_group.is_some())
                    .count(),
                1
            );
            assert!(matches!(
                *gated.effect,
                Effect::Counter {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ));
        } else {
            assert_eq!(nodes.len(), 5, "{root:#?}");
            assert!(matches!(
                *gated.effect,
                Effect::SearchLibrary { reveal: true, .. }
            ));
            assert!(matches!(
                *nodes[3].effect,
                Effect::ChangeZone {
                    origin: Some(Zone::Library),
                    destination: Zone::Hand,
                    ..
                }
            ));
            assert!(matches!(
                *nodes[4].effect,
                Effect::Shuffle {
                    target: TargetFilter::Controller
                }
            ));
            assert!(nodes[3..]
                .iter()
                .all(|a| a.sub_link == SubAbilityLink::ContinuationStep));
        }
    }
}

// Synthetic: no printed Denied! variant omits the choice or disclosure,
// inserts a draw, or substitutes a random reveal or revealing search.
#[test]
fn chosen_name_reveal_refuses_unbound_guards() {
    for prefix in [
        "Target spell's controller reveals their hand.",
        "Choose a card name.",
        "Choose a card name, then target spell's controller reveals their hand. Draw a card.",
        "Choose a card name, then target spell's controller reveals a card at random from their hand.",
        "Choose a card name. Search your library for a card and reveal it.",
    ] {
        let text = format!("{prefix} If a card with the chosen name is revealed this way, counter that spell.");
        let def = parse_effect_chain(&text, AbilityKind::Spell);
        assert!(chain_effects(&def).iter().any(|e| matches!(e, Effect::Unimplemented { name, .. } if name == "reveal_outcome_unbound")), "{text}: {def:?}");
    }
}

// Synthetic: no printed card has these broken chains. They remove or separate
// the reveal in Vesuvan Drifter, Isolated Watchtower and Fisher's Talent to
// check that the guard is refused, never resolved unconditionally.
#[test]
fn single_top_reveal_refuses_unbound_guards() {
    for text in [
        "Draw a card. If you reveal a creature card this way, gain 1 life.",
        "Look at the top card of your library. If a basic land card is revealed this way, put it onto the battlefield tapped.",
        "Look at the top card of your library. Gain 1 life if you revealed it this way.",
        "Reveal the top card of your library. Draw a card. If you reveal a creature card this way, gain 1 life.",
    ] {
        let def = parse_effect_chain(text, AbilityKind::Spell);
        assert!(chain_effects(&def).iter().any(|e| matches!(e, Effect::Unimplemented { name, .. } if name == "reveal_outcome_unbound")), "{text}: {def:?}");
    }
}

// The positive case is Isolated Watchtower's printed clause. The refusals are
// synthetic: no printed card has these malformed descriptions or trailing
// words. They alter Vesuvan Drifter's and Isolated Watchtower's guards to check
// full consumption. "was revealed" is Stomping Slabs' tense (a seven-card reveal).
#[test]
fn single_top_reveal_consumes_the_whole_description_and_guard() {
    let (gate, body) = conditions::single_reveal_guard(
        "If a basic land card is revealed this way, put it onto the battlefield tapped.",
        conditions::single_reveal_object_condition,
    )
    .unwrap();
    assert_eq!(body, "put it onto the battlefield tapped.");
    assert!(matches!(gate, AbilityCondition::TargetMatchesFilter {
        filter: TargetFilter::Typed(TypedFilter { type_filters, properties, .. }), ..
    } if type_filters == [TypeFilter::Land] && properties == [FilterProp::HasSupertype { value: Supertype::Basic }]));
    for text in [
        "If you reveal a creature card this way twice, draw a card.",
        "If you reveal a creature card painted yesterday this way, draw a card.",
        "If a basic land card was revealed this way twice, draw a card.",
        "If a basic land card painted yesterday is revealed this way, draw a card.",
    ] {
        assert!(
            conditions::single_reveal_guard(text, conditions::single_reveal_object_condition)
                .is_none(),
            "{text}"
        );
    }
}

// Synthetic: no printed Stomping Slabs omits or separates these instructions,
// uses a single or optional reveal, or substitutes a private look or search.
#[test]
fn literal_reveal_refuses_unproven_piles() {
    for prefix in [
        "",
        "Reveal the top card of your library, then put those cards on the bottom of your library in any order.",
        "You may reveal the top seven cards of your library, then put those cards on the bottom of your library in any order.",
        "Look at the top seven cards of your library, then put those cards on the bottom of your library in any order.",
        "Search your library for a card and reveal it.",
        "Reveal the top seven cards of your library.",
        "Reveal the top seven cards of your library, then put those cards on the bottom of your library in any order. Draw a card.",
    ] {
        let text = format!("{prefix} If a card named Stomping Slabs was revealed this way, ~ deals 7 damage to any target.");
        let def = parse_effect_chain(text.trim(), AbilityKind::Spell);
        assert!(chain_effects(&def).iter().any(|e| matches!(e, Effect::Unimplemented { name, .. } if name == "reveal_outcome_unbound")), "{text}: {def:?}");
    }
}

// The positive case is Stomping Slabs' printed guard. The refusals are
// synthetic: no printed card uses plural agreement with a singular card or
// adds trailing words to this guard.
#[test]
fn literal_reveal_requires_singular_agreement_and_complete_guard() {
    let (gate, body) = conditions::single_reveal_guard(
        "If a card named Stomping Slabs was revealed this way, ~ deals 7 damage to any target.",
        conditions::named_reveal_condition,
    )
    .expect("the printed guard binds");
    assert_eq!(body, "~ deals 7 damage to any target.");
    assert!(
        matches!(
            &gate,
            AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::FilteredTrackedSetSize { filter, .. },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            } if crate::types::ability::is_card_with_literal_name(filter)
        ),
        "{gate:?}"
    );
    for suffix in ["were revealed this way", "was revealed this way twice"] {
        let text =
            format!("If a card named Stomping Slabs {suffix}, ~ deals 7 damage to any target.");
        assert!(
            conditions::single_reveal_guard(&text, conditions::named_reveal_condition).is_none()
        );
    }
}

const HAUNTING: &str = "Each player reveals the top card of their library. For each creature card revealed this way, create a token that's a copy of that card, except it's 1/1, it's a Spirit in addition to its other types, and it has flying. If no creature cards were revealed this way, return Haunting Imitation to its owner's hand.";

fn assert_printed_revealed_copies() {
    let parsed = parse_card(HAUNTING, "Haunting Imitation", &[], &["Sorcery"]);
    assert!(
        parsed.parse_warnings.is_empty(),
        "{:?}",
        parsed.parse_warnings
    );
    let [reveal] = parsed.abilities.as_slice() else {
        panic!("expected one spell")
    };
    assert_eq!(reveal.kind, AbilityKind::Spell);
    assert_eq!(reveal.player_scope, Some(PlayerFilter::All));
    assert!(matches!(
        *reveal.effect,
        Effect::RevealTop {
            player: TargetFilter::ScopedPlayer,
            count: 1
        }
    ));
    let copy = reveal.sub_ability.as_deref().unwrap();
    assert_eq!(copy.sub_link, SubAbilityLink::SequentialSibling);
    assert!(
        copy.repeat_for.is_none() && copy.player_scope.is_none(),
        "unexpected copy iteration in {:#?}",
        parse_effect_chain_ir(
            &normalize_card_name_refs(HAUNTING, "Haunting Imitation"),
            AbilityKind::Spell,
            &mut ParseContext::default(),
        )
        .clauses
    );
    assert_eq!(copy.repeat_timing, RepeatForTiming::Sequential);
    let Effect::CopyTokenOf {
        target:
            TargetFilter::TrackedSetFiltered {
                id: TrackedSetId(0),
                filter,
                caused_by: None,
            },
        source_filter: None,
        count: QuantityExpr::Fixed { value: 1 },
        owner: TargetFilter::Controller,
        ..
    } = &*copy.effect
    else {
        panic!("{copy:?}")
    };
    assert!(
        matches!(filter.as_ref(), TargetFilter::Typed(t) if t.type_filters == [TypeFilter::Creature])
    );
    let guard = copy.sub_ability.as_deref().unwrap();
    assert_eq!(guard.sub_link, SubAbilityLink::SequentialSibling);
    assert!(guard.player_scope.is_none() && guard.sub_ability.is_none());
    assert!(matches!(
        *guard.effect,
        Effect::Bounce {
            target: TargetFilter::SelfRef,
            destination: None,
            ..
        }
    ));
    assert!(
        matches!(&guard.condition, Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref { qty: QuantityRef::FilteredTrackedSetSize { filter: checked, caused_by: None, destination: None } },
        comparator: Comparator::EQ, rhs: QuantityExpr::Fixed { value: 0 },
    }) if checked == filter)
    );
}

// Synthetic: no printed Haunting Imitation omits, scopes differently or
// interrupts the reveal, changes the copy operand/verb, or tests another type.
#[test]
fn plural_reveal_refuses_unproved_population_and_operand() {
    assert_printed_revealed_copies();
    let text = normalize_card_name_refs(HAUNTING, "Haunting Imitation");
    for (from, to) in [
        ("Each player reveals the top card of their library. ", ""),
        ("Each player reveals", "Each opponent reveals"),
        ("Each player reveals", "Each player may reveal"),
        ("the top card", "the top two cards"),
        ("For each", "Draw a card. For each"),
        ("If no", "Reveal the top card of your library. If no"),
        ("If no creature", "If no land"),
        ("card revealed", "card exiled"),
        ("return ~ to its owner's hand", "each player draws a card"),
    ] {
        let altered = text.replace(from, to);
        assert_ne!(altered, text);
        let def = parse_effect_chain(&altered, AbilityKind::Spell);
        assert!(chain_effects(&def).iter().any(|e| matches!(e, Effect::Unimplemented { name, .. } if name == "reveal_outcome_unbound")), "{altered}: {def:?}");
    }
}

// Synthetic: no printed Haunting Imitation combines the scalar repeat with
// an independent copy source_filter. Inject it in IR to isolate that check.
#[test]
fn plural_reveal_refuses_competing_copy_source() {
    assert_printed_revealed_copies();
    let text = normalize_card_name_refs(HAUNTING, "Haunting Imitation");
    let mut ir = parse_effect_chain_ir(&text, AbilityKind::Spell, &mut ParseContext::default());
    let [_, copy, guard] = ir.clauses.as_mut_slice() else {
        panic!("expected three clauses")
    };
    let Some(AbilityCondition::QuantityCheck { lhs, .. }) = &guard.condition else {
        panic!("expected check")
    };
    copy.repeat_for = Some(lhs.clone());
    copy.repeat_timing = RepeatForTiming::SimultaneousInstances;
    let Effect::CopyTokenOf {
        target,
        source_filter,
        ..
    } = &mut copy.parsed.effect
    else {
        panic!("expected copy")
    };
    let TargetFilter::TrackedSetFiltered { filter, .. } =
        std::mem::replace(target, TargetFilter::ParentTarget)
    else {
        panic!("expected filtered set")
    };
    *source_filter = Some(TargetFilter::Any);
    assert!(bind_revealed_copies(&mut ir.clauses, &filter).is_none());
    let Effect::CopyTokenOf { source_filter, .. } = &mut ir.clauses[1].parsed.effect else {
        unreachable!()
    };
    *source_filter = None;
    assert!(bind_revealed_copies(&mut ir.clauses, &filter).is_some());
}

// Synthetic: no printed Haunting Imitation uses these mismatched nouns,
// verbs, unparsed modifiers or trailing words.
#[test]
fn plural_reveal_requires_agreement_and_complete_description() {
    let printed = "If no creature cards were revealed this way, return Haunting Imitation to its owner's hand.";
    let (filter, body) = conditions::plural_reveal_guard(printed).unwrap();
    assert!(matches!(filter, TargetFilter::Typed(t) if t.type_filters == [TypeFilter::Creature]));
    assert_eq!(body, "return Haunting Imitation to its owner's hand.");
    assert!(
        conditions::single_reveal_guard(printed, conditions::single_reveal_object_condition)
            .is_none()
    );
    for (from, to) in [
        ("cards", "card"),
        ("were", "was"),
        ("were", "is"),
        ("cards", "painted yesterday cards"),
        ("this way", "this way twice"),
    ] {
        assert!(
            conditions::plural_reveal_guard(&printed.replace(from, to)).is_none(),
            "{to}"
        );
    }
}

// CR 202.3: only the batch forms that admit a mana-value suffix carry the limit.
// Perception Bobblehead prints the "them" clause and Talent of the Telepath "the
// revealed cards". The others are synthetic: no printed card pairs them with
// "mana value 3 or less", and the nearest is Sunbird's Invocation.
#[test]
fn cast_batch_suffix_keeps_the_pronoun_distinction() {
    for noun in [
        "them",
        "cards revealed this way",
        "the cards revealed this way",
    ] {
        let text = format!("a spell with mana value 3 or less from among {noun}");
        assert!(matches!(
            parse_dig_peek_suffix_mv_constraint(&text),
            Some(CastPermissionConstraint::ManaValue {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 3 },
            })
        ));
    }
    let those = "a spell with mana value 3 or less from among those cards";
    assert_eq!(
        cast_batch_anaphor(those),
        Some(CastBatchAnaphor::ThoseCards)
    );
    assert!(parse_dig_peek_suffix_mv_constraint(those).is_none());
    assert!(cast_batch_anaphor("from among the revealed cards").is_none());
}

fn name_gate() -> AbilityCondition {
    AbilityCondition::RevealedHasCardType {
        card_types: Vec::new(),
        additional_filter: None,
        subtype_filter: Some(Box::new(TargetFilter::HasChosenName)),
    }
}

fn instructions(head: &AbilityDefinition) -> Vec<&AbilityDefinition> {
    std::iter::successors(Some(head), |def| def.sub_ability.as_deref()).collect()
}

fn condition_if_warning(parsed: &crate::parser::oracle::ParsedAbilities) -> bool {
    parsed.parse_warnings.iter().any(|warning| {
        matches!(
            warning,
            crate::parser::oracle_ir::diagnostic::OracleDiagnostic::SwallowedClause {
                detector,
                ..
            } if detector == "Condition_If"
        )
    })
}

/// CR 201.2a + CR 608.2c: the chosen-name guard gates the first instruction
/// after the one-card reveal, and only that one.
#[test]
fn chosen_name_guard_gates_the_first_instruction_after_the_reveal() {
    let gate = name_gate();
    for (oracle, name, types, expected_len) in [
        (
            "{3}, {T}: Choose a card name, then reveal a card at random from your hand. If that card has the chosen name, this artifact deals 2 damage to any target.",
            "Cursed Scroll",
            "Artifact",
            3,
        ),
        (
            "{3}, {T}: Choose a card name, then reveal a card at random from your hand. If that card has the chosen name, this creature deals 2 damage to any target.",
            "Magus of the Scroll",
            "Creature",
            3,
        ),
        (
            "Choose a nonland card name, then reveal the top card of your library. If that card has the chosen name, you draw three cards.",
            "Mise",
            "Instant",
            3,
        ),
        (
            "{1}, {T}: Choose a card name, then reveal the top card of your library. If that card has the chosen name, sacrifice this artifact and draw three cards. Activate only as a sorcery.",
            "Diviner's Lockbox",
            "Artifact",
            4,
        ),
    ] {
        let parsed = parse_card(oracle, name, &[], &[types]);
        let nodes = instructions(&parsed.abilities[0]);
        assert_eq!(nodes.len(), expected_len, "{name}");
        assert!(matches!(nodes[0].effect.as_ref(), Effect::Choose { .. }));
        for (index, node) in nodes.iter().enumerate() {
            assert_eq!(
                node.condition.as_ref(),
                (index == 2).then_some(&gate),
                "{name} instruction {index}"
            );
        }
        assert!(!condition_if_warning(&parsed), "{name}");
    }
}

#[test]
fn chosen_name_guard_and_its_opposite_on_petra_sphinx() {
    let parsed = parse_card(
        "{T}: Target player chooses a card name, then reveals the top card of their library. If that card has the chosen name, that player puts it into their hand. If it doesn't, the player puts it into their graveyard.",
        "Petra Sphinx",
        &[],
        &["Creature"],
    );
    let nodes = instructions(&parsed.abilities[0]);
    let [_, _, put] = nodes.as_slice() else {
        panic!("expected choose, reveal and one gated move: {nodes:?}")
    };
    assert!(matches!(
        put.effect.as_ref(),
        Effect::ChangeZone {
            destination: Zone::Hand,
            ..
        }
    ));
    assert_eq!(put.condition, Some(name_gate()));
    let otherwise = put.else_ability.as_deref().expect("the opposite branch");
    assert!(matches!(
        otherwise.effect.as_ref(),
        Effect::ChangeZone {
            destination: Zone::Graveyard,
            ..
        }
    ));
    assert_eq!(
        otherwise.condition,
        Some(AbilityCondition::Not {
            condition: Box::new(name_gate())
        })
    );
    assert!(!condition_if_warning(&parsed));
}

#[test]
fn chosen_name_guard_inside_dementia_slivers_granted_ability() {
    let parsed = parse_card(
        "All Slivers have \"{T}: Choose a card name. Target opponent reveals a card at random from their hand. If that card has the chosen name, that player discards it. Activate only during your turn.\"",
        "Dementia Sliver",
        &[],
        &["Creature"],
    );
    let [crate::types::ability::ContinuousModification::GrantAbility { definition }] =
        parsed.statics[0].modifications.as_slice()
    else {
        panic!("expected one granted ability");
    };
    let nodes = instructions(definition);
    let [_, _, discard] = nodes.as_slice() else {
        panic!("expected choose, reveal and discard: {nodes:?}")
    };
    assert!(matches!(
        discard.effect.as_ref(),
        Effect::DiscardCard { .. }
    ));
    assert_eq!(discard.condition, Some(name_gate()));
    assert!(!condition_if_warning(&parsed));
}

/// Vexing Arcanix's "Otherwise" and Conundrum Sphinx's per-player names are
/// not supported, so neither gets the gate.
#[test]
fn chosen_name_guard_leaves_unsupported_cards_alone() {
    let arcanix = parse_card(
        "{3}, {T}: Target player chooses a card name, then reveals the top card of their library. If that card has the chosen name, that player puts it into their hand. Otherwise, they put it into their graveyard and this artifact deals 2 damage to them.",
        "Vexing Arcanix",
        &[],
        &["Artifact"],
    );
    let json = serde_json::to_string(&arcanix).unwrap();
    assert!(json.contains("ChangeZone"));
    assert!(json.contains("\"name\":\"otherwise\""), "{json}");
    assert!(!json.contains("RevealedHasCardType"));

    let conundrum = parse_card(
        "Flying\nWhenever this creature attacks, each player chooses a card name. Then each player reveals the top card of their library. If the card a player revealed has the name they chose, that player puts it into their hand. If it doesn't, that player puts it on the bottom of their library.",
        "Conundrum Sphinx",
        &["Flying"],
        &["Creature"],
    );
    let json = serde_json::to_string(&conundrum).unwrap();
    assert!(json.contains("PutAtLibraryPosition"));
    assert!(!json.contains("RevealedHasCardType"));
    assert!(condition_if_warning(&conundrum));
}

// Synthetic: no printed card has these shapes. Nearest: Cursed Scroll with no
// name choice, Mise with a draw in between, Diviner's Lockbox revealing two.
#[test]
fn chosen_name_guard_requires_a_named_single_reveal() {
    for oracle in [
        "{3}, {T}: Reveal a card at random from your hand. If that card has the chosen name, this artifact deals 2 damage to any target.",
        "{1}, {T}: Choose a card name, then reveal the top card of your library. Draw a card. If that card has the chosen name, sacrifice this artifact.",
        "{1}, {T}: Choose a card name, then reveal the top two cards of your library. If that card has the chosen name, sacrifice this artifact.",
    ] {
        let parsed = parse_card(oracle, "Test Relic", &[], &["Artifact"]);
        let json = serde_json::to_string(&parsed).unwrap();
        assert!(!json.contains("HasChosenName"), "{oracle}");
        assert!(condition_if_warning(&parsed), "{oracle}");
    }
}
