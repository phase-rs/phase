import { beforeEach, describe, it, expect, vi } from 'vitest';
import {
  parseDeckFile,
  exportDeckFile,
  parseMtgaDeck,
  exportMtgaDeck,
  detectAndParseDeck,
  deriveImportedDeckName,
  deckEntryKey,
  deduplicateEntries,
  type DeckEntry,
  looksCommanderSingleton,
  repairParsedDeck,
  removeOneCopy,
  assignOathbreakerSlots,
  expandParsedDeck,
  parsedDeckHasCards,
} from '../deckParser';
import { resolveCommander } from '../commanderResolution';
import { inferCommander } from '../engineRuntime';

vi.mock('../engineRuntime', () => ({
  inferCommander: vi.fn(),
}));

describe('deckParser', () => {
  const minstrel = 'The Wandering Minstrel';
  const fin403 = { name: minstrel, sourcePrinting: { setCode: 'fin', collectorNumber: '403' }, finishIntent: 'foil' as const };
  const ardenn = { name: 'Ardenn, Intrepid Archaeologist', sourcePrinting: { setCode: 'cmr', collectorNumber: '549' }, finishIntent: 'etched' };

  it.each([parseDeckFile, parseMtgaDeck])('keeps printed commander metadata through text ingress and both exports', (parse) => {
    const main = '1 Lightning Bolt (M11) 149 *F*';
    const first = `1 ${minstrel} (FIN) 403 *F*`;
    const second = `1 ${ardenn.name} (CMR) 549 *E*`;
    const side = '1 Island';
    const texts = [
      `[Commander]\n${first}\n${second}\n[Main]\n${main}\n[Sideboard]\n${side}`,
      `[Main]\n${main}\n${first} [Commander]\n${second} [Commander]\n[Sideboard]\n${side}`,
      `${main}\n\nSIDEBOARD:\n${side}\n\n${first}\n${second}`,
    ];
    for (const text of texts) {
      const deck = parse(text);
      expect(deck.commander).toEqual([fin403, ardenn]);
      expect(deck.main).toHaveLength(1);
      expect(deck.sideboard).toEqual([{ count: 1, name: 'Island' }]);
      const forge = exportDeckFile(deck);
      const mtga = exportMtgaDeck(deck);
      for (const exported of [forge, mtga]) {
        expect(exported.split('\n')).toEqual(expect.arrayContaining([first, second]));
        expect(parse(exported)).toEqual(deck);
      }
      expect(forge).toContain('1 Lightning Bolt+|M11|[149]');
      expect(mtga).toContain(main);
    }
  });

  it('takes the competing main copy after sideboard promotion and keeps the promoted printing', () => {
    const main = `49 Forest\n1 ${minstrel} (FIN) 249\n49 Island`;
    const side = `1 ${minstrel} (FIN) 403 *F*`;
    const explicit = parseMtgaDeck(`${main}\nSideboard\n${side}`);
    for (const promoted of [parseMtgaDeck(`${main}\n\n${side}`), repairParsedDeck(explicit)]) {
      expect(JSON.stringify(promoted.main)).toBe(JSON.stringify([
        { count: 49, name: 'Forest' }, { count: 49, name: 'Island' },
      ]));
      expect(promoted.sideboard).toEqual([]);
      expect(promoted.commander).toEqual([fin403]);
    }
    expect(explicit.commander).toBeUndefined();
    expect(explicit.main).toHaveLength(3);
    expect(explicit.sideboard).toHaveLength(1);
    const noMatch = parseMtgaDeck(`49 Forest\n50 Island\n\n${side}`);
    expect(JSON.stringify(noMatch.main)).toBe('[{"count":49,"name":"Forest"},{"count":50,"name":"Island"}]');
    expect(noMatch.sideboard).toEqual([]);
    expect(noMatch.commander).toEqual([fin403]);
  });

  it('keeps a bare declaration available for a later repair and skips zero-count rows', async () => {
    const text = `Commander\n1 ${minstrel}\nDeck\n48 Forest\n0 ${minstrel}\n1 ${minstrel}\n1 ${minstrel} (FIN) 249\n1 ${minstrel} (FIN) 403 *F*\n47 Island`;
    const main = [
      { count: 48, name: 'Forest' },
      { count: 1, name: minstrel, sourcePrinting: { setCode: 'fin', collectorNumber: '249' } },
      { count: 1, ...fin403 },
      { count: 47, name: 'Island' },
    ];
    const parsed = parseMtgaDeck(text);
    expect(JSON.stringify(parsed.main)).toBe(JSON.stringify(main));
    expect(parsed.commander).toEqual([minstrel]);
    const repaired = await resolveCommander(parsed);
    expect(JSON.stringify(repaired.main)).toBe(JSON.stringify([main[0], main[2], main[3]]));
    expect(repaired.commander).toEqual([{ name: minstrel, sourcePrinting: main[1].sourcePrinting }]);
    const zero = { ...main[1], count: 0 };
    const netted = repairParsedDeck({ main: [zero, { count: 1, ...fin403 }], sideboard: [], commander: [minstrel] });
    expect(netted.main).toEqual([zero]);
    expect(netted.commander).toEqual([fin403]);
  });

  it('keeps a declared Chandra printing across both name-matched decrements', () => {
    const name = 'Chandra, Torch of Defiance';
    const chandra = { name, sourcePrinting: { setCode: 'kld', collectorNumber: '110' }, finishIntent: 'foil' as const };
    const bolt = { name: 'Lightning Bolt', sourcePrinting: { setCode: 'm11', collectorNumber: '149' } };
    const retained = { count: 58, name: 'Mountain' };
    const deck = {
      commander: [chandra], sideboard: [],
      main: [retained, { count: 1, name }, { count: 1, ...chandra }, { count: 1, ...bolt }],
    };
    const confirmed = assignOathbreakerSlots(deck, name, bolt.name);
    expect(JSON.stringify(confirmed.main)).toBe(JSON.stringify([retained]));
    expect(confirmed.commander).toEqual([chandra]);
    expect(confirmed.signature_spell).toEqual([bolt.name]);
  });

  it.each([
    ['*F*', 'foil'], ['*fOiL*', 'foil'], ['[fOiL]', 'foil'], ['(Foil)', 'foil'],
    ['f', 'foil'], ['*E*', 'etched'], ['*eTcHeD*', 'etched'], ['[Etched]', 'etched'], ['(eTcHeD)', 'etched'],
  ])('captures the existing case-insensitive suffix %s without changing import recovery', (marker, finishIntent) => {
    for (const parse of [parseDeckFile, parseMtgaDeck]) {
      expect(parse(`1 Hazmat Suit (Used) ${marker}`).main).toEqual([
        { name: 'Hazmat Suit (Used)', count: 1, finishIntent },
      ]);
      expect(parse(`2 Hazmat Suit (Used) (UST) 57 ${marker}`).main).toEqual([
        { name: 'Hazmat Suit (Used)', count: 2, sourcePrinting: { setCode: 'ust', collectorNumber: '57' }, finishIntent },
      ]);
      expect(parse(`1 ${marker}`).main).toEqual([]);
    }
  });

  it.each([parseDeckFile, parseMtgaDeck])('retains physical finish intent through both exporters', (parse) => {
    const deck = parse([
      '1 Foil',
      '1 Foil *F*',
      '1 Foil (PCY) 34 Foil',
      '1 Hazmat Suit (Used) (UST) 57 *eTcHeD*',
      '1 Hazmat Suit (Used)+|UST|[*F*]',
      '1 Squall, SeeD Mercenary () 547 <surge foil>',
      '1 Squall, SeeD Mercenary (FIN) 547 <surge foil>',
      '1 Eternal Witness (CMM) 286 *F*',
      '1 Eternal Witness (CMM) 286',
    ].join('\n'));
    expect(deck.main.map(({ name, finishIntent, sourcePrinting }) => [name, finishIntent, sourcePrinting?.collectorNumber])).toEqual([
      ['Foil', undefined, undefined],
      ['Foil', 'foil', undefined],
      ['Foil', 'foil', '34'],
      ['Hazmat Suit (Used)', 'etched', '57'],
      ['Hazmat Suit (Used)', 'foil', '*F*'],
      ['Squall, SeeD Mercenary', 'foil', undefined],
      ['Squall, SeeD Mercenary', 'surge', '547'],
      ['Eternal Witness', 'foil', '286'],
      ['Eternal Witness', undefined, '286'],
    ]);
    expect(parse(exportDeckFile(deck))).toEqual(deck);
    expect(parse(exportMtgaDeck(deck))).toEqual(deck);
  });

  it('groups physical siblings within the original printing order and removes one exact copy', () => {
    const deck = parseMtgaDeck([
      'Deck',
      '2 Squall, SeeD Mercenary (FIN) 243',
      '1 Squall, SeeD Mercenary (FIN) 547 <surge foil>',
      '1 Squall, SeeD Mercenary (FIN) 243 *F*',
      '3 Squall, SeeD Mercenary (FIN) 243',
    ].join('\n'));
    expect(deck.main.map((row) => [row.sourcePrinting?.collectorNumber, row.finishIntent, row.count])).toEqual([
      ['243', undefined, 5], ['243', 'foil', 1], ['547', 'surge', 1],
    ]);
    expect(removeOneCopy(deck.main, deck.main[1])).toEqual([deck.main[0], deck.main[2]]);
  });

  it('normalizes malformed and source-less treatment requests without losing their rows', () => {
    const marked: DeckEntry = {
      name: 'Eternal Witness', count: 2, finishIntent: 'foil',
      sourcePrinting: { setCode: 'cmm', collectorNumber: '286' },
    };
    const malformed = { ...marked, finishIntent: { foil: 7 } } as unknown as DeckEntry;
    const sourceLess: DeckEntry = { name: 'Squall, SeeD Mercenary', count: 1, finishIntent: 'surge' };
    expect(repairParsedDeck({ main: [malformed, marked], sideboard: [sourceLess] })).toMatchObject({
      main: [{ name: marked.name, sourcePrinting: marked.sourcePrinting, count: 2 }, marked],
      sideboard: [{ ...sourceLess, finishIntent: 'foil' }],
    });
    expect(repairParsedDeck({ main: [malformed, marked], sideboard: [] }).main[0]).not.toHaveProperty('finishIntent');
  });

  it('removes one copy by name from the first positive matching row', () => {
    const zero = { count: 0, name: 'Forest', sourcePrinting: { setCode: 'one', collectorNumber: '276' } };
    const positive = { count: 2, name: 'Forest', sourcePrinting: { setCode: 'dmu', collectorNumber: '277' } };

    expect(removeOneCopy([zero, positive], 'forest')).toEqual([zero, { ...positive, count: 1 }]);
  });

  it('removes one copy by exact key from the first positive matching row', () => {
    const zero = { count: 0, name: 'Forest', sourcePrinting: { setCode: 'one', collectorNumber: '276' } };
    const positive = { ...zero, count: 1 };

    expect(removeOneCopy([zero, positive], positive)).toEqual([zero]);
  });

  it('moves the selected Oathbreaker and signature spell into their special slots', () => {
    const result = assignOathbreakerSlots(
      {
        main: [
          { count: 1, name: 'Daretti, Ingenious Iconoclast' },
          { count: 2, name: 'Scheming Symmetry' },
          { count: 1, name: 'Mountain' },
        ],
        sideboard: [],
      },
      'Daretti, Ingenious Iconoclast',
      'Scheming Symmetry',
    );

    expect(result.commander).toEqual(['Daretti, Ingenious Iconoclast']);
    expect(result.signature_spell).toEqual(['Scheming Symmetry']);
    expect(result.main).toEqual([
      { count: 1, name: 'Scheming Symmetry' },
      { count: 1, name: 'Mountain' },
    ]);
  });

  it('parses simple deck: "4 Lightning Bolt" -> { count: 4, name: "Lightning Bolt" }', () => {
    const result = parseDeckFile('4 Lightning Bolt');
    expect(result.main).toEqual([{ count: 4, name: 'Lightning Bolt' }]);
    expect(result.sideboard).toEqual([]);
  });

  it('parses "4x Lightning Bolt" format', () => {
    const result = parseDeckFile('4x Lightning Bolt');
    expect(result.main).toEqual([{ count: 4, name: 'Lightning Bolt' }]);
  });

  it('parses optional-x counts on MTGA printing lines', () => {
    const content = `Commander
1x Lagomos, Hand of Hatred (DMU) 205

Deck
9x Mountain (DMU) 280
14x Swamp (DMU) 279`;
    const result = detectAndParseDeck(content);

    expect(result.commander).toEqual([{ name: 'Lagomos, Hand of Hatred', sourcePrinting: { setCode: 'dmu', collectorNumber: '205' } }]);
    expect(result.main).toEqual([
      {
        count: 9,
        name: 'Mountain',
        sourcePrinting: { setCode: 'dmu', collectorNumber: '280' },
      },
      {
        count: 14,
        name: 'Swamp',
        sourcePrinting: { setCode: 'dmu', collectorNumber: '279' },
      },
    ]);
  });

  it('parses MTGA printing lines with a lowercase (Scryfall-style) set code', () => {
    // Several exporters emit lowercase set codes. The set/number must be parsed
    // out as a sourcePrinting, not swallowed into the card name.
    const result = detectAndParseDeck('1 Lightning Bolt (2xm) 123');

    expect(result.main).toEqual([
      {
        count: 1,
        name: 'Lightning Bolt',
        sourcePrinting: { setCode: '2xm', collectorNumber: '123' },
      },
    ]);
  });

  it('parses lowercase and uppercase set codes to the same result', () => {
    const lower = detectAndParseDeck('2 Counterspell (mh2) 267').main;
    const upper = detectAndParseDeck('2 Counterspell (MH2) 267').main;

    expect(lower).toEqual(upper);
    expect(lower).toEqual([
      {
        count: 2,
        name: 'Counterspell',
        sourcePrinting: { setCode: 'mh2', collectorNumber: '267' },
      },
    ]);
  });

  it('parses [Main] and [Sideboard] sections', () => {
    const content = `[Main]
4 Lightning Bolt
2 Mountain
[Sideboard]
3 Red Elemental Blast`;
    const result = parseDeckFile(content);
    expect(result.main).toEqual([
      { count: 4, name: 'Lightning Bolt' },
      { count: 2, name: 'Mountain' },
    ]);
    expect(result.sideboard).toEqual([
      { count: 3, name: 'Red Elemental Blast' },
    ]);
  });

  it('skips comment lines starting with #', () => {
    const content = `# This is a comment
4 Lightning Bolt
# Another comment
2 Mountain`;
    const result = parseDeckFile(content);
    expect(result.main).toHaveLength(2);
  });

  it('skips empty lines', () => {
    const content = `4 Lightning Bolt

2 Mountain

`;
    const result = parseDeckFile(content);
    expect(result.main).toHaveLength(2);
  });

  it('exportDeckFile produces valid .dck format', () => {
    const deck = {
      main: [
        { count: 4, name: 'Lightning Bolt' },
        { count: 2, name: 'Mountain' },
      ],
      sideboard: [{ count: 3, name: 'Red Elemental Blast' }],
    };
    const output = exportDeckFile(deck);
    expect(output).toBe(
      '[Main]\n4 Lightning Bolt\n2 Mountain\n[Sideboard]\n3 Red Elemental Blast\n',
    );
  });

  it('round-trips: parse then export produces equivalent deck', () => {
    const original = `[Main]
4 Lightning Bolt
2 Mountain
[Sideboard]
3 Red Elemental Blast
`;
    const deck = parseDeckFile(original);
    const exported = exportDeckFile(deck);
    const reparsed = parseDeckFile(exported);
    expect(reparsed).toEqual(deck);
  });

  it('handles case-insensitive section headers', () => {
    const content = `[MAIN]
4 Lightning Bolt
[SIDEBOARD]
2 Pyroblast`;
    const result = parseDeckFile(content);
    expect(result.main).toHaveLength(1);
    expect(result.sideboard).toHaveLength(1);
  });

  it('defaults to main section when no header present', () => {
    const content = `4 Lightning Bolt
2 Mountain`;
    const result = parseDeckFile(content);
    expect(result.main).toHaveLength(2);
    expect(result.sideboard).toEqual([]);
  });

  it('sets companion field without adding to sideboard', () => {
    const content = `[Companion]
1 Lurrus of the Dream-Den
[Main]
4 Lightning Bolt`;
    const result = parseDeckFile(content);
    expect(result.companion).toBe('Lurrus of the Dream-Den');
    // Companion name recorded; sideboard entry comes from [Sideboard] section
    expect(result.sideboard).toEqual([]);
    expect(result.main).toHaveLength(1);
  });

  it('parses planar deck sections without mixing them into main or sideboard', () => {
    const content = `[Main]
4 Lightning Bolt
[Planar Deck]
1 The Aether Flues
1 Spatial Merging`;
    const result = parseDeckFile(content);
    expect(result.main).toEqual([{ count: 4, name: 'Lightning Bolt' }]);
    expect(result.sideboard).toEqual([]);
    expect(result.planar_deck).toEqual(['The Aether Flues', 'Spatial Merging']);
  });

  it('parses scheme deck sections without mixing them into main or sideboard', () => {
    const content = `[Main]
4 Lightning Bolt
[Scheme Deck]
1 Your Puny Minds Cannot Fathom
1 My Genius Knows No Bounds`;
    const result = parseDeckFile(content);
    expect(result.main).toEqual([{ count: 4, name: 'Lightning Bolt' }]);
    expect(result.sideboard).toEqual([]);
    expect(result.scheme_deck).toEqual([
      'Your Puny Minds Cannot Fathom',
      'My Genius Knows No Bounds',
    ]);
  });
});

describe('parseMtgaDeck', () => {
  it('parses MTGA format lines into main deck', () => {
    const content = '4 Lightning Bolt (FDN) 123\n2 Counterspell (MKM) 56';
    const result = parseMtgaDeck(content);
    expect(result.main).toMatchObject([
      { count: 4, name: 'Lightning Bolt' },
      { count: 2, name: 'Counterspell' },
    ]);
    expect(result.sideboard).toEqual([]);
  });

  it('puts cards after blank line into sideboard', () => {
    const content = `4 Lightning Bolt (FDN) 123
2 Mountain (FDN) 280

3 Red Elemental Blast (LEA) 166`;
    const result = parseMtgaDeck(content);
    expect(result.main).toHaveLength(2);
    expect(result.sideboard).toMatchObject([
      { count: 3, name: 'Red Elemental Blast' },
    ]);
  });

  it('ignores empty lines at start/end and comment lines', () => {
    const content = `
# This is a comment
4 Lightning Bolt (FDN) 123
# Another comment
2 Mountain (FDN) 280
`;
    const result = parseMtgaDeck(content);
    expect(result.main).toHaveLength(2);
  });

  it('handles "Deck" and "Sideboard" header labels', () => {
    const content = `Deck
4 Lightning Bolt (FDN) 123
2 Mountain (FDN) 280
Sideboard
3 Red Elemental Blast (LEA) 166`;
    const result = parseMtgaDeck(content);
    expect(result.main).toMatchObject([
      { count: 4, name: 'Lightning Bolt' },
      { count: 2, name: 'Mountain' },
    ]);
    expect(result.sideboard).toMatchObject([
      { count: 3, name: 'Red Elemental Blast' },
    ]);
  });

  it('handles MTGA-style Deck and Sideboard headers with simple card lines', () => {
    const content = `Deck
4 Lightning Bolt
2 Mountain
Sideboard
3 Red Elemental Blast`;
    const result = detectAndParseDeck(content);
    expect(result.main).toEqual([
      { count: 4, name: 'Lightning Bolt' },
      { count: 2, name: 'Mountain' },
    ]);
    expect(result.sideboard).toEqual([
      { count: 3, name: 'Red Elemental Blast' },
    ]);
  });

  it('handles "Companion" header label', () => {
    const content = `Companion
1 Lurrus of the Dream-Den (IKO) 226

Deck
4 Lightning Bolt (FDN) 123`;
    const result = parseMtgaDeck(content);
    // Companion name recorded; sideboard entry comes from Sideboard section
    expect(result.main).toHaveLength(1);
    expect(result.companion).toBe('Lurrus of the Dream-Den');
    expect(result.sideboard).toEqual([]);
  });

  it('handles multi-word card names with special characters', () => {
    const content = "2 Lim-Dul's Vault (ALL) 107";
    const result = parseMtgaDeck(content);
    expect(result.main).toMatchObject([
      { count: 2, name: "Lim-Dul's Vault" },
    ]);
  });

  it('promotes a trailing singleton sideboard card to commander for commander-shaped imports', () => {
    const content = `1 Sol Ring *F*
90 Swamp
8 Plains

1 Dark Leo & Shredder *E*`;
    const result = parseMtgaDeck(content);
    expect(result.main).toEqual([
      { count: 1, name: 'Sol Ring', finishIntent: 'foil' },
      { count: 90, name: 'Swamp' },
      { count: 8, name: 'Plains' },
    ]);
    expect(result.sideboard).toEqual([]);
    expect(result.commander).toEqual([{ name: 'Dark Leo & Shredder', finishIntent: 'etched' }]);
  });

  it('leaves a single-slash split-card name as typed', () => {
    const result = parseMtgaDeck('1 Revival/Revenge');
    expect(result.main).toEqual([
      { count: 1, name: 'Revival/Revenge' },
    ]);
  });

  it('leaves a multi-part single-slash name as typed', () => {
    const result = parseMtgaDeck('1 Who / What / When / Where / Why');
    expect(result.main).toEqual([
      { count: 1, name: 'Who / What / When / Where / Why' },
    ]);
  });

  it('preserves a printed name that contains a bare "/"', () => {
    // "Summon: Choco/Mog" is a single-faced card whose real name contains a
    // bare "/". The engine resolves single-slash split-card names to their
    // front face itself (card_db.rs::split_composite_name), so the client no
    // longer rewrites either shape.
    expect(parseMtgaDeck('1 Summon: Choco/Mog').main).toEqual([
      { count: 1, name: 'Summon: Choco/Mog' },
    ]);
    expect(parseDeckFile('1 Summon: Choco/Mog').main).toEqual([
      { count: 1, name: 'Summon: Choco/Mog' },
    ]);
    const repaired = repairParsedDeck({
      main: [{ count: 1, name: 'Summon: Choco/Mog' }],
      sideboard: [],
    });
    expect(repaired.main).toEqual([{ count: 1, name: 'Summon: Choco/Mog' }]);
    const repairedCommander = repairParsedDeck({
      main: [],
      sideboard: [],
      commander: ['Summon: Choco/Mog'],
    });
    expect(repairedCommander.commander).toEqual(['Summon: Choco/Mog']);
  });

  it('preserves a printed name that literally contains "//" (issue #4790)', () => {
    // "SP//dr, Piloted by Peni" is a single-faced card whose real name contains
    // "//" with no surrounding spaces. Splitting it into "SP // dr, ..." breaks
    // the engine's exact-name lookup, so the card is left unrecognized.
    const result = parseMtgaDeck('1 SP//dr, Piloted by Peni');
    expect(result.main).toEqual([
      { count: 1, name: 'SP//dr, Piloted by Peni' },
    ]);
  });

  it('leaves an already-canonical split name unchanged', () => {
    const result = parseMtgaDeck('1 Fire // Ice');
    expect(result.main).toEqual([
      { count: 1, name: 'Fire // Ice' },
    ]);
  });

  it('canonicalizes irregular spacing around a "//" separator', () => {
    // A "//" with whitespace on either side is a separator; collapse the
    // spacing to canonical " // " (but a glued "//" like SP//dr is left alone).
    expect(parseMtgaDeck('1 Fire// Ice').main).toEqual([{ count: 1, name: 'Fire // Ice' }]);
    expect(parseMtgaDeck('1 Wear //Tear').main).toEqual([{ count: 1, name: 'Wear // Tear' }]);
  });

  it('keeps real double-faced card names intact (spaced and one-sided spacing)', () => {
    // These are genuine DFCs whose two faces are separated by "//". Real
    // importers (Moxfield/Archidekt/MTGA) emit the canonical spaced form, which
    // must pass through unchanged; one-sided spacing is repaired to canonical.
    expect(parseMtgaDeck('1 Peter Parker // The Amazing Spider-Man').main).toEqual([
      { count: 1, name: 'Peter Parker // The Amazing Spider-Man' },
    ]);
    expect(parseMtgaDeck('1 Witch Enchanter // Witch-blessed Meadow').main).toEqual([
      { count: 1, name: 'Witch Enchanter // Witch-blessed Meadow' },
    ]);
    expect(parseMtgaDeck('1 Peter Parker //The Amazing Spider-Man').main).toEqual([
      { count: 1, name: 'Peter Parker // The Amazing Spider-Man' },
    ]);
  });

  it('leaves a glued double-faced name glued (engine resolves it via the front face)', () => {
    // A fully glued "A//B" is syntactically indistinguishable from a printed
    // name like "SP//dr", so the parser leaves it verbatim. The engine's
    // lookup_key splits on bare "//" and resolves it to the front face, so the
    // deck still loads.
    expect(parseMtgaDeck('1 Peter Parker//The Amazing Spider-Man').main).toEqual([
      { count: 1, name: 'Peter Parker//The Amazing Spider-Man' },
    ]);
    expect(parseMtgaDeck('1 Witch Enchanter//Witch-blessed Meadow').main).toEqual([
      { count: 1, name: 'Witch Enchanter//Witch-blessed Meadow' },
    ]);
  });

  it('preserves an explicit sideboard header instead of promoting commander heuristically', () => {
    const content = `Deck
1 Sol Ring
90 Swamp
8 Plains
Sideboard
1 Dark Leo & Shredder`;
    const result = parseMtgaDeck(content);
    expect(result.commander).toBeUndefined();
    expect(result.sideboard).toEqual([
      { count: 1, name: 'Dark Leo & Shredder' },
    ]);
  });

  it('preserves sticker sheets through repair and expansion', () => {
    const repaired = repairParsedDeck({
      main: [{ count: 1, name: 'Sol Ring' }],
      sideboard: [],
      sticker_sheets: ['sheet-1', 'sheet-2', 'sheet-3'],
    });

    expect(repaired.sticker_sheets).toEqual(['sheet-1', 'sheet-2', 'sheet-3']);
    expect(expandParsedDeck(repaired).sticker_sheets).toEqual(['sheet-1', 'sheet-2', 'sheet-3']);
  });

  it('preserves planar decks through repair and expansion', () => {
    const repaired = repairParsedDeck({
      main: [{ count: 1, name: 'Sol Ring' }],
      sideboard: [],
      planar_deck: ['The Aether Flues', 'Spatial Merging'],
    });

    expect(repaired.planar_deck).toEqual(['The Aether Flues', 'Spatial Merging']);
    expect(expandParsedDeck(repaired).planar_deck).toEqual(['The Aether Flues', 'Spatial Merging']);
  });
});

describe('detectAndParseDeck', () => {
  it('parses Forge .dck files with metadata, printing data, foil suffixes, and sections', () => {
    const content = `[metadata]
Name=Bloodlines
[Main]
1 Anje, Maid of Dishonor|VOW|[309]
1 Olivia Voldaren+|SLD|[1264]
2 Swamp|JMP|[60]|#{markedColors=B}
[Sideboard]
1 Bloodtracker|LCC|[186]
[Commander]
1 Edgar Markov|INR|[328]`;

    const result = detectAndParseDeck(content);

    expect(result.main).toEqual([
      {
        count: 1,
        name: 'Anje, Maid of Dishonor',
        sourcePrinting: { setCode: 'vow', collectorNumber: '309' },
      },
      {
        count: 1,
        name: 'Olivia Voldaren',
        sourcePrinting: { setCode: 'sld', collectorNumber: '1264' },
        finishIntent: 'foil',
      },
      {
        count: 2,
        name: 'Swamp',
        sourcePrinting: { setCode: 'jmp', collectorNumber: '60' },
      },
    ]);
    expect(result.sideboard).toEqual([
      {
        count: 1,
        name: 'Bloodtracker',
        sourcePrinting: { setCode: 'lcc', collectorNumber: '186' },
      },
    ]);
    expect(result.commander).toEqual([{ name: 'Edgar Markov', sourcePrinting: { setCode: 'inr', collectorNumber: '328' } }]);
    expect(deriveImportedDeckName(content, result)).toBe('Bloodlines');
  });

  it('auto-detects MTGA format and parses correctly', () => {
    const mtgaContent = '4 Lightning Bolt (FDN) 123\n2 Counterspell (MKM) 56';
    const result = detectAndParseDeck(mtgaContent);
    expect(result.main).toMatchObject([
      { count: 4, name: 'Lightning Bolt' },
      { count: 2, name: 'Counterspell' },
    ]);
  });

  it('auto-detects .dck format and parses correctly', () => {
    const dckContent = `[Main]
4 Lightning Bolt
2 Mountain`;
    const result = detectAndParseDeck(dckContent);
    expect(result.main).toEqual([
      { count: 4, name: 'Lightning Bolt' },
      { count: 2, name: 'Mountain' },
    ]);
  });

  it('detects plain "count CardName" as .dck format', () => {
    const plainContent = '4 Lightning Bolt\n2 Mountain';
    const result = detectAndParseDeck(plainContent);
    expect(result.main).toEqual([
      { count: 4, name: 'Lightning Bolt' },
      { count: 2, name: 'Mountain' },
    ]);
  });

  it('detects simple Deck/Sideboard sections and preserves sideboard cards', () => {
    const content = `Deck
4 Lightning Bolt

Sideboard
3 Red Elemental Blast`;
    const result = detectAndParseDeck(content);
    expect(result.main).toEqual([
      { count: 4, name: 'Lightning Bolt' },
    ]);
    expect(result.sideboard).toEqual([
      { count: 3, name: 'Red Elemental Blast' },
    ]);
  });

  it('detects simple Deck/Planar Deck sections and preserves planar cards', () => {
    const content = `Deck
4 Lightning Bolt

Planar Deck
1 The Aether Flues
1 Spatial Merging`;
    const result = detectAndParseDeck(content);
    expect(result.main).toEqual([
      { count: 4, name: 'Lightning Bolt' },
    ]);
    expect(result.planar_deck).toEqual(['The Aether Flues', 'Spatial Merging']);
  });

  it('parses MTGO TLR exports with SIDEBOARD colon and trailing commander', () => {
    const content = `1 Ajani, Nacatl Pariah
1 Wrenn and Six
1 Wooded Foothills

SIDEBOARD:
1 Absolute Grace
1 Celestial Purge
1 Unlicensed Hearse

1 Marath, Will of the Wild`;

    const result = detectAndParseDeck(content);

    expect(result.main).toEqual([
      { count: 1, name: 'Ajani, Nacatl Pariah' },
      { count: 1, name: 'Wrenn and Six' },
      { count: 1, name: 'Wooded Foothills' },
    ]);
    expect(result.sideboard).toEqual([
      { count: 1, name: 'Absolute Grace' },
      { count: 1, name: 'Celestial Purge' },
      { count: 1, name: 'Unlicensed Hearse' },
    ]);
    expect(result.commander).toEqual(['Marath, Will of the Wild']);
  });

  it('parses MTGA lines with empty set codes (Archidekt Three Visits export)', () => {
    const content = '1 Three Visits () 315';
    const result = detectAndParseDeck(content);
    expect(result.main).toEqual([{ count: 1, name: 'Three Visits' }]);
  });

  it('strips nonnumeric collector-number suffixes from MTGA-style lines', () => {
    const content = [
      '1 Arcane Signet () 1F★',
      '1 Arcane Denial () 22a',
      '1 Mental Misstep () 2023-1',
      '1 Narset, Parter of Veils (WAR) 61★',
    ].join('\n');

    const result = detectAndParseDeck(content);
    expect(result.main).toMatchObject([
      { count: 1, name: 'Arcane Signet' },
      { count: 1, name: 'Arcane Denial' },
      { count: 1, name: 'Mental Misstep' },
      { count: 1, name: 'Narset, Parter of Veils' },
    ]);
  });

  it('strips foil indicators from MTGA-format lines', () => {
    const content = [
      '1 Lightning Bolt (FDN) 123 *F*',
      '1 Counterspell (MKM) 56 [Foil]',
      '1 Sol Ring (SOC) 128 (Etched)',
      '1 Swords to Plowshares (STA) 10 *Foil*',
    ].join('\n');
    const result = detectAndParseDeck(content);
    expect(result.main).toMatchObject([
      { count: 1, name: 'Lightning Bolt' },
      { count: 1, name: 'Counterspell' },
      { count: 1, name: 'Sol Ring' },
      { count: 1, name: 'Swords to Plowshares' },
    ]);
    expect(result.main[0].sourcePrinting).toEqual({ setCode: 'fdn', collectorNumber: '123' });
  });

  it('strips bare F foil suffix from MTGA-format lines', () => {
    const result = detectAndParseDeck('1 Lightning Bolt (FDN) 123 F');
    expect(result.main).toMatchObject([{ count: 1, name: 'Lightning Bolt' }]);
    expect(result.main[0].sourcePrinting).toEqual({ setCode: 'fdn', collectorNumber: '123' });
  });

  it('strips Moxfield etched (*E*) markers from MTGA-format lines', () => {
    const result = detectAndParseDeck('1x Grand Arbiter Augustin IV (2X2) 501 *E*');
    expect(result.main).toMatchObject([{ count: 1, name: 'Grand Arbiter Augustin IV' }]);
    expect(result.main[0].sourcePrinting).toEqual({ setCode: '2x2', collectorNumber: '501' });
  });

  it('strips etched markers from simple (non-set) lines', () => {
    const result = detectAndParseDeck('1 Sol Ring *E*');
    expect(result.main).toMatchObject([{ count: 1, name: 'Sol Ring' }]);
    expect(result.main[0].sourcePrinting).toBeUndefined();
  });

  it('extracts set/number even when an unrecognized annotation trails the line', () => {
    // Any trailing token after the collector number (unknown finish code,
    // language tag, etc.) must not demote the line to the simple matcher,
    // which would swallow the set and number into the card name.
    const result = detectAndParseDeck('1 Lightning Bolt (FDN) 123 *XYZ*');
    expect(result.main).toMatchObject([{ count: 1, name: 'Lightning Bolt' }]);
    expect(result.main[0].sourcePrinting).toEqual({ setCode: 'fdn', collectorNumber: '123' });
  });

  it('routes inline [Commander] annotations to the commander slot', () => {
    const content = `1 Zimone, Infinite Analyst (SOC) 10 [Commander {top}]
1 Sol Ring (SOC) 128`;
    const result = detectAndParseDeck(content);
    expect(result.commander).toEqual([{ name: 'Zimone, Infinite Analyst', sourcePrinting: { setCode: 'soc', collectorNumber: '10' } }]);
    expect(result.main).toMatchObject([{ count: 1, name: 'Sol Ring' }]);
  });

  it('routes inline *CMDR* annotations on simple lines to the commander slot', () => {
    const content = `1 Atraxa, Praetors' Voice *CMDR*
1 Sol Ring`;
    const result = detectAndParseDeck(content);
    expect(result.commander).toEqual(["Atraxa, Praetors' Voice"]);
    expect(result.main).toEqual([{ count: 1, name: 'Sol Ring' }]);
  });

  it('routes inline [Companion] annotation to the companion field', () => {
    const content = `1 Lurrus of the Dream-Den (IKO) 226 [Companion]
1 Sol Ring (SOC) 128`;
    const result = detectAndParseDeck(content);
    expect(result.companion).toBe('Lurrus of the Dream-Den');
    expect(result.main).toMatchObject([{ count: 1, name: 'Sol Ring' }]);
  });

  it('recognizes "Commanders" section header (Archidekt categorized export)', () => {
    const content = `Commanders
1 Zimone, Infinite Analyst (SOC) 10

Deck
1 Sol Ring (SOC) 128`;
    const result = detectAndParseDeck(content);
    expect(result.commander).toEqual([{ name: 'Zimone, Infinite Analyst', sourcePrinting: { setCode: 'soc', collectorNumber: '10' } }]);
    expect(result.main).toMatchObject([{ count: 1, name: 'Sol Ring' }]);
  });

  it('removes one matching main-deck copy when a commander is explicit', () => {
    const content = `Commander
1 Zimone, Infinite Analyst
Deck
1 Zimone, Infinite Analyst
1 Sol Ring`;
    const result = detectAndParseDeck(content);
    expect(result.commander).toEqual(['Zimone, Infinite Analyst']);
    expect(result.main).toEqual([{ count: 1, name: 'Sol Ring' }]);
  });

  it('repairs saved decks that still have the commander in the main deck', () => {
    const result = repairParsedDeck({
      commander: ['Zimone, Infinite Analyst'],
      main: [
        { count: 1, name: 'Zimone, Infinite Analyst' },
        { count: 1, name: 'Sol Ring' },
      ],
      sideboard: [],
    });
    expect(result.commander).toEqual(['Zimone, Infinite Analyst']);
    expect(result.main).toEqual([{ count: 1, name: 'Sol Ring' }]);
  });

  it('exports planar deck sections that round-trip through the parser', () => {
    const deck = {
      main: [{ count: 4, name: 'Lightning Bolt' }],
      sideboard: [],
      planar_deck: ['The Aether Flues', 'Spatial Merging'],
    };
    const exported = exportDeckFile(deck);
    expect(exported).toBe(
      '[Main]\n4 Lightning Bolt\n[Planar Deck]\n1 The Aether Flues\n1 Spatial Merging\n',
    );
    expect(parseDeckFile(exported)).toEqual(deck);
  });

  it('exports scheme deck sections that round-trip through the parser', () => {
    const deck = {
      main: [{ count: 4, name: 'Lightning Bolt' }],
      sideboard: [],
      scheme_deck: ['Your Puny Minds Cannot Fathom', 'My Genius Knows No Bounds'],
    };
    const exported = exportDeckFile(deck);
    expect(exported).toBe(
      '[Main]\n4 Lightning Bolt\n[Scheme Deck]\n1 Your Puny Minds Cannot Fathom\n1 My Genius Knows No Bounds\n',
    );
    expect(parseDeckFile(exported)).toEqual(deck);
  });

  it('exports planar deck sections in MTGA format', () => {
    const deck = {
      main: [{ count: 4, name: 'Lightning Bolt' }],
      sideboard: [],
      planar_deck: ['The Aether Flues', 'Spatial Merging'],
    };
    const exported = exportMtgaDeck(deck);
    expect(exported).toBe(
      'Deck\n4 Lightning Bolt\n\nPlanar Deck\n1 The Aether Flues\n1 Spatial Merging\n',
    );
    expect(parseMtgaDeck(exported)).toEqual(deck);
  });

  it('exports scheme deck sections in MTGA format', () => {
    const deck = {
      main: [{ count: 4, name: 'Lightning Bolt' }],
      sideboard: [],
      scheme_deck: ['Your Puny Minds Cannot Fathom', 'My Genius Knows No Bounds'],
    };
    const exported = exportMtgaDeck(deck);
    expect(exported).toBe(
      'Deck\n4 Lightning Bolt\n\nScheme Deck\n1 Your Puny Minds Cannot Fathom\n1 My Genius Knows No Bounds\n',
    );
    expect(parseMtgaDeck(exported)).toEqual(deck);
  });
});

describe('sourcePrinting capture', () => {
  it('captures set code and collector number from MTGA format', () => {
    const result = parseMtgaDeck('4 Lightning Bolt (FDN) 123');
    expect(result.main[0]).toEqual({
      count: 4,
      name: 'Lightning Bolt',
      sourcePrinting: { setCode: 'fdn', collectorNumber: '123' },
    });
  });

  it('lowercases set codes to match Scryfall printings', () => {
    const result = parseMtgaDeck('1 Counterspell (MKM) 56');
    expect(result.main[0].sourcePrinting?.setCode).toBe('mkm');
  });

  it('omits sourcePrinting for empty set code parens', () => {
    const result = detectAndParseDeck('1 Three Visits () 315');
    expect(result.main[0].sourcePrinting).toBeUndefined();
  });

  it('omits sourcePrinting for simple (non-MTGA) format lines', () => {
    const result = parseDeckFile('4 Lightning Bolt');
    expect(result.main[0].sourcePrinting).toBeUndefined();
  });

  it.each([
    ['a missing set code', { collectorNumber: '276' }],
    ['an empty set code', { setCode: '', collectorNumber: '276' }],
    ['an empty collector number', { setCode: 'one', collectorNumber: '' }],
    ['a blank collector number', { setCode: 'one', collectorNumber: ' ' }],
  ])('keys a stored printing with %s like an entry without printing data', (_case, sourcePrinting) => {
    const entry = { count: 1, name: 'Forest' };
    const malformed = { ...entry, sourcePrinting } as DeckEntry;
    expect(deckEntryKey(malformed)).toBe(deckEntryKey(entry));
    expect(repairParsedDeck({ main: [entry, malformed], sideboard: [] }).main).toEqual([{ count: 2, name: 'Forest' }]);
  });

  it('keeps set-only printings apart from numbered ones and exports them without a printing', () => {
    const setOnly = { count: 1, name: 'Counterspell', sourcePrinting: { setCode: '5ed' } };
    const numbered = { ...setOnly, sourcePrinting: { setCode: '5ed', collectorNumber: '77' } };
    const deck = repairParsedDeck({ main: [setOnly, numbered, setOnly], sideboard: [] });
    expect(deck.main).toEqual([{ ...setOnly, count: 2 }, numbered]);
    expect(exportMtgaDeck({ main: [{ ...setOnly, finishIntent: 'foil' }], sideboard: [] })).toContain('1 Counterspell *F*');
  });

  it('merges matching printings case-insensitively by set and keeps collector numbers exact', () => {
    const entry = { count: 2, name: 'Forest', sourcePrinting: { setCode: 'one', collectorNumber: '276a' } };
    expect(deduplicateEntries([
      entry,
      { ...entry, sourcePrinting: { setCode: 'ONE', collectorNumber: '276a' } },
      { ...entry, sourcePrinting: { setCode: 'one', collectorNumber: '276A' } },
      { count: 3, name: 'Forest' },
      { count: 5, name: 'Forest' },
    ])).toEqual([
      { ...entry, count: 4 },
      { ...entry, sourcePrinting: { setCode: 'one', collectorNumber: '276A' } },
      { count: 8, name: 'Forest' },
    ]);
  });

  it.each([
    ['MTGA', 'Deck\n4 Forest (ONE) 276\n3 Forest (DMU) 277\n5 Forest (NEO) 292'],
    ['Forge', '[Main]\n4 Forest|ONE|[276]\n3 Forest|DMU|[277]\n5 Forest|NEO|[292]'],
  ])('keeps three Forest printings in %s imports', (_format, text) => {
    expect(detectAndParseDeck(text).main).toEqual([
      { count: 4, name: 'Forest', sourcePrinting: { setCode: 'one', collectorNumber: '276' } },
      { count: 3, name: 'Forest', sourcePrinting: { setCode: 'dmu', collectorNumber: '277' } },
      { count: 5, name: 'Forest', sourcePrinting: { setCode: 'neo', collectorNumber: '292' } },
    ]);
  });

  it('counts all printings of a non-basic together for singleton detection', () => {
    const deck = detectAndParseDeck('1 Lightning Bolt (FDN) 123\n1 Lightning Bolt (A25) 141');
    expect(deck.main).toHaveLength(2);
    expect(looksCommanderSingleton(deck.main)).toBe(false);
  });

  it.each([
    ['Forge', exportDeckFile, '276\nA'],
  ] as const)('exports a plain %s line for an unrepresentable collector number', (_format, exporter, collectorNumber) => {
    const entry = { count: 4, name: 'Forest' };
    const exported = exporter({
      main: [{ ...entry, sourcePrinting: { setCode: 'one', collectorNumber } }],
      sideboard: [],
    });
    expect(exported.split('\n')).toContain('4 Forest');
    expect(detectAndParseDeck(exported).main).toEqual([entry]);
  });

  it('keeps an admitted collector that contains a closing bracket in Forge export', () => {
    const deck = parseMtgaDeck('Deck\n4 Forest (ONE) 276]');
    const exported = exportDeckFile(deck);
    expect(exported.split('\n')).toContain('4 Forest (ONE) 276]');
    expect(parseDeckFile(exported)).toEqual(deck);
  });

  it.each(['276 A', 'F'])('uses delimited Forge syntax in MTGA export for collector %s', (collectorNumber) => {
    const deck = parseDeckFile(`[Main]\n4 Forest|ONE|[${collectorNumber}]`);
    const exported = exportMtgaDeck(deck);
    expect(exported.split('\n')).toContain(`4 Forest|ONE|[${collectorNumber}]`);
    expect(parseMtgaDeck(exported)).toEqual(deck);
  });

  it.each([
    [exportMtgaDeck, '4 Forest (ONE) 276a', '1 Negate (NEO) A-12'],
    [exportDeckFile, '4 Forest|ONE|[276a]', '1 Negate|NEO|[A-12]'],
  ])('round-trips main and sideboard printings with %s', (exporter, mainLine, sideboardLine) => {
    const parsed = detectAndParseDeck(
      'Deck\n4 Forest (ONE) 276a\n3 Forest (DMU) 276\n5 Forest (NEO) 12★\n2 Forest\n\nSideboard\n1 Negate (NEO) A-12',
    );
    const exported = exporter(parsed);
    expect(exported).toContain(mainLine);
    expect(exported).toContain(sideboardLine);
    expect(detectAndParseDeck(exported)).toEqual(parsed);
  });

  it.each([
    ['Hazmat Suit (Used)', 'UST', 'ust', '57'],
    ['Imaginary Friends (Plane)', 'PSSC', 'pssc', '5'],
    ['Math is for Blockers (Plane)', 'PSSC', 'pssc', '7'],
  ])('keeps a parenthesized word that ends the card name: %s', (name, set, setCode, collectorNumber) => {
    const result = detectAndParseDeck(`1 ${name} (${set}) ${collectorNumber}`);
    expect(result.main).toEqual([{ count: 1, name, sourcePrinting: { setCode, collectorNumber } }]);
  });

  it('keeps a parenthesized word in the name when a finish or commander annotation trails the line', () => {
    const foil = detectAndParseDeck('1 Hazmat Suit (Used) (UST) 57 *F*');
    expect(foil.main).toEqual([
      { count: 1, name: 'Hazmat Suit (Used)', sourcePrinting: { setCode: 'ust', collectorNumber: '57' }, finishIntent: 'foil' },
    ]);

    const commander = detectAndParseDeck(
      '1 Imaginary Friends (Plane) (PSSC) 5 [Commander {top}]\n1 Sol Ring (SOC) 128',
    );
    expect(commander.commander).toEqual([{ name: 'Imaginary Friends (Plane)', sourcePrinting: { setCode: 'pssc', collectorNumber: '5' } }]);
  });

  it('reads a parenthesized word with no set code after it as part of the name', () => {
    const result = detectAndParseDeck('1 Hazmat Suit (Used)\n1 Sol Ring (SOC) 128');
    expect(result.main).toEqual([
      { count: 1, name: 'Hazmat Suit (Used)' },
      { count: 1, name: 'Sol Ring', sourcePrinting: { setCode: 'soc', collectorNumber: '128' } },
    ]);
  });

  it('takes the set parens before the collector number when a parenthesized annotation follows it', () => {
    const result = detectAndParseDeck('1 Sol Ring (SOC) 128 (JP) [Ramp]');
    expect(result.main).toEqual([
      { count: 1, name: 'Sol Ring', sourcePrinting: { setCode: 'soc', collectorNumber: '128' } },
    ]);
  });
});

describe('deriveImportedDeckName', () => {
  it('uses a deck name declared in import metadata', () => {
    const content = `About
Name Lagomos Sacrifice Pauper Duel Commander

Commander
1x Lagomos, Hand of Hatred (DMU) 205`;
    const deck = detectAndParseDeck(content);

    expect(deriveImportedDeckName(content, deck)).toBe('Lagomos Sacrifice Pauper Duel Commander');
  });

  it('derives a default name from a commander when metadata has no name', () => {
    const content = `Commander
1x Lagomos, Hand of Hatred (DMU) 205`;
    const deck = detectAndParseDeck(content);

    expect(deriveImportedDeckName(content, deck)).toBe('Lagomos, Hand of Hatred Deck');
  });

  it('falls back to a generic imported deck name for nonempty non-commander lists', () => {
    const content = '4 Lightning Bolt';
    const deck = detectAndParseDeck(content);

    expect(deriveImportedDeckName(content, deck)).toBe('Imported Deck');
  });
});

describe('resolveCommander waterfall', () => {
  beforeEach(() => {
    vi.mocked(inferCommander).mockReset().mockResolvedValue(null);
  });

  it('promotes the first eligible card when the deck is 100 singletons', async () => {
    vi.mocked(inferCommander).mockResolvedValue('Zimone, Infinite Analyst');

    const main = [
      { count: 1, name: 'Sol Ring' },
      { count: 1, name: 'Zimone, Infinite Analyst' },
      ...Array.from({ length: 86 }, (_, i) => ({ count: 1, name: `Card ${i}` })),
      { count: 7, name: 'Island' },
      { count: 5, name: 'Forest' },
    ];
    const resolved = await resolveCommander({ main, sideboard: [] });

    expect(resolved.commander).toEqual(['Zimone, Infinite Analyst']);
    expect(resolved.main[0].name).toBe('Sol Ring');
    expect(resolved.main).not.toContainEqual({ count: 1, name: 'Zimone, Infinite Analyst' });
    expect(resolved.main).toHaveLength(87 + 2);
    expect(vi.mocked(inferCommander).mock.calls).toEqual([[main]]);
  });

  it('promotes the positive commander copy and preserves zero-count rows', async () => {
    const name = 'Isamaru, Hound of Konda';
    vi.mocked(inferCommander).mockResolvedValue(name);
    const deck = detectAndParseDeck(`0 ${name} (CHK) 19\n1 ${name} (JMP) 116\n99 Plains\n0 Sol Ring`);

    const resolved = await resolveCommander(deck);

    expect(resolved.commander).toEqual([{ name, sourcePrinting: { setCode: 'jmp', collectorNumber: '116' } }]);
    expect(resolved.main.reduce((sum, entry) => sum + entry.count, 0)).toBe(99);
    expect(resolved.main).toEqual([
      { count: 0, name, sourcePrinting: { setCode: 'chk', collectorNumber: '19' } },
      { count: 99, name: 'Plains' },
      { count: 0, name: 'Sol Ring' },
    ]);
  });

  it('does not promote a deck when the engine returns null', async () => {
    const main = [
      { count: 1, name: 'Sol Ring' },
      ...Array.from({ length: 86 }, (_, i) => ({ count: 1, name: `Card ${i}` })),
      { count: 7, name: 'Island' },
      { count: 6, name: 'Forest' },
    ];
    const resolved = await resolveCommander({ main, sideboard: [] });

    expect(resolved.commander).toBeUndefined();
    expect(resolved.main).toEqual(main);
  });

  it.each([
    ['an existing commander', { commander: ['Zimone, Infinite Analyst'], sideboard: [] }],
    ['a retained sideboard', { sideboard: [{ name: 'Opt', count: 2 }] }],
  ] as const)('skips inference for %s and promotes once it is cleared', async (_label, zones) => {
    const main = [{ name: 'Zimone, Infinite Analyst', count: 1 }, { name: 'Forest', count: 99 }];
    const deck = { ...zones, main, sideboard: [...zones.sideboard], commander: 'commander' in zones ? [...zones.commander] : undefined };
    vi.mocked(inferCommander).mockResolvedValue(main[0].name);

    expect(await resolveCommander(deck)).toEqual(repairParsedDeck(deck));
    expect(inferCommander).not.toHaveBeenCalled();
    expect(await resolveCommander({ main, sideboard: [] })).toMatchObject({
      commander: [main[0].name], main: [main[1]],
    });
    expect(vi.mocked(inferCommander).mock.calls).toEqual([[main]]);
  });

  it('end-to-end: handles an unmarked Archidekt-style 100-card paste with empty set codes', async () => {
    vi.mocked(inferCommander).mockResolvedValue('Zimone, Infinite Analyst');

    // 87 singletons + 7 Snow-Covered Wastes + 6 Forest = 100 cards, no commander/sideboard headers.
    // Includes "Three Visits () 315" with an empty set code (Archidekt edge case).
    const singletons = Array.from({ length: 86 }, (_, i) =>
      i === 30 ? '1 Three Visits () 315' : `1 Generic Card ${i} (SOC) ${i + 1}`
    );
    const content = [
      '1 Zimone, Infinite Analyst (SOC) 10',
      ...singletons,
      '7 Snow-Covered Wastes (MH3) 229',
      '4 Forest (SOS) 280',
      '2 Forest (ONE) 276',
    ].join('\n');

    const parsed = detectAndParseDeck(content);
    expect(parsed.commander).toBeUndefined();
    expect(parsed.main).toContainEqual(expect.objectContaining({ count: 1, name: 'Three Visits' }));
    expect(parsed.main[0]).toMatchObject({ count: 1, name: 'Zimone, Infinite Analyst' });

    const resolved = await resolveCommander(parsed);
    expect(vi.mocked(inferCommander).mock.calls).toEqual([[
      [
        { name: 'Zimone, Infinite Analyst', count: 1 },
        ...Array.from({ length: 86 }, (_, i) => ({ name: i === 30 ? 'Three Visits' : `Generic Card ${i}`, count: 1 })),
        { name: 'Snow-Covered Wastes', count: 7 },
        { name: 'Forest', count: 4 },
        { name: 'Forest', count: 2 },
      ],
    ]]);
    expect(resolved.main).toEqual(parsed.main.slice(1));
    expect(resolved.commander).toEqual([{ name: 'Zimone, Infinite Analyst', sourcePrinting: { setCode: 'soc', collectorNumber: '10' } }]);
    expect(resolved.main).not.toContainEqual({ count: 1, name: 'Zimone, Infinite Analyst' });
    expect(resolved.main.filter(({ name }) => name === 'Forest')).toEqual([
      { count: 4, name: 'Forest', sourcePrinting: { setCode: 'sos', collectorNumber: '280' } },
      { count: 2, name: 'Forest', sourcePrinting: { setCode: 'one', collectorNumber: '276' } },
    ]);
    expect(resolved.main.reduce((s, e) => s + e.count, 0)).toBe(99);
  });

  it.each([
    [99, 0, 'Isamaru, Hound of Konda'],
    [97, 2, null],
  ] as const)('sends parsed counts with %i Plains and %i Sol Ring', async (plains, ring, answer) => {
    const name = 'Isamaru, Hound of Konda';
    const deck = detectAndParseDeck(`1 ${name}\n${plains} Plains\n${ring} Sol Ring`);
    const rows = [{ name, count: 1 }, { name: 'Plains', count: plains }, { name: 'Sol Ring', count: ring }];
    vi.mocked(inferCommander).mockResolvedValue(answer);
    const resolved = await resolveCommander(deck);
    expect(vi.mocked(inferCommander).mock.calls).toEqual([[rows]]);
    expect(resolved.commander).toEqual(answer === null ? undefined : [answer]);
    expect(resolved.main).toEqual(answer === null ? rows : rows.slice(1));
  });

  it('keeps a wrong-size deck unmarked after either null or a query rejection', async () => {
    const deck = { main: [{ count: 60, name: 'Mountain' }], sideboard: [] };
    expect(await resolveCommander(deck)).toEqual(repairParsedDeck(deck));
    expect(vi.mocked(inferCommander).mock.calls).toEqual([[deck.main]]);

    vi.mocked(inferCommander).mockRejectedValueOnce(new Error('engine unavailable'));
    expect(await resolveCommander(deck)).toEqual(repairParsedDeck(deck));
    expect(vi.mocked(inferCommander).mock.calls).toEqual([[deck.main], [deck.main]]);
  });

  it('bypasses inference for an empty main deck', async () => {
    const deck = { main: [], sideboard: [] };
    expect(await resolveCommander(deck)).toEqual(repairParsedDeck(deck));
    expect(inferCommander).not.toHaveBeenCalled();
  });
});

describe('expandParsedDeck', () => {
  it('expands count-grouped entries into a flat name list', () => {
    const result = expandParsedDeck({
      main: [
        { count: 4, name: 'Lightning Bolt' },
        { count: 2, name: 'Mountain' },
      ],
      sideboard: [{ count: 3, name: 'Pyroblast' }],
    });
    expect(result.main_deck).toEqual([
      'Lightning Bolt',
      'Lightning Bolt',
      'Lightning Bolt',
      'Lightning Bolt',
      'Mountain',
      'Mountain',
    ]);
    expect(result.sideboard).toEqual(['Pyroblast', 'Pyroblast', 'Pyroblast']);
  });

  it('preserves the commander slot when present (regression: host Start-Game deck-invalid)', () => {
    const result = expandParsedDeck({
      main: [{ count: 99, name: 'Island' }],
      sideboard: [],
      commander: ['Kenrith, the Returned King'],
    });
    expect(result.commander).toEqual(['Kenrith, the Returned King']);
  });

  it('defaults commander to an empty array when absent', () => {
    const result = expandParsedDeck({
      main: [{ count: 60, name: 'Swamp' }],
      sideboard: [],
    });
    expect(result.commander).toEqual([]);
  });
});

describe('parsedDeckHasCards', () => {
  it('returns false when no deck lines were recognized', () => {
    expect(parsedDeckHasCards(detectAndParseDeck('asdasd'))).toBe(false);
  });

  it('returns true when main-deck cards were parsed', () => {
    expect(parsedDeckHasCards(detectAndParseDeck('4 Lightning Bolt'))).toBe(true);
  });
});

describe('registered supplementary decks', () => {
  const sheets = [
    'Playable Delusionary Hydra', 'Notorious Sliver War', 'Demonic Tourist Laser',
    'Night Brushwagg Ringmaster', 'Sassy Gremlin Blood', 'Giant Mana Cake',
    'Weird Angel Flame', 'Slimy Burrito Illusion', 'Narrow-Minded Baloney Fireworks',
    'Sticky Kavu Daredevil', 'Snazzy Aether Homunculus',
  ];

  it.each([
    ['attraction_deck', 'Attractions', 'Clown Extruder', 'Foam Weapons Kiosk'],
    ['contraption_deck', 'Contraption', 'Arms Depot', 'Bee-Bee Gun'],
    ['sticker_sheets', 'Stickers', sheets[0], sheets[1]],
  ] as const)('keeps %s active across a blank line in a named or printed decklist', (section, heading, first, second) => {
    for (const printed of [false, true]) {
      const label = printed ? heading : `  [${heading.toUpperCase()}]:  `;
      const suffix = printed ? ' (UNF) 1' : '';
      const deck = detectAndParseDeck(`${label}\n2 ${first}${suffix}\n\n1 ${second}${suffix}\nSideboard\n1 Forest`);
      expect(deck[section]).toEqual([first, first, second]);
      expect(deck.sideboard).toEqual([{ count: 1, name: 'Forest' }]);
      expect(deck.main).toEqual([]);
    }
  });

  it.each([
    ['.dck', parseDeckFile, ''],
    ['MTGA', parseMtgaDeck, ' (UNF) 1'],
  ] as const)('bounds each %s supplementary section before expanding counted copies', (_format, parse, suffix) => {
    for (const [section, heading, name] of [
      ['planar_deck', 'Planar Deck', 'The Eon Fog'],
      ['scheme_deck', 'Scheme Deck', 'My Genius Knows No Bounds'],
      ['attraction_deck', 'Attraction Deck', 'Clown Extruder'],
      ['contraption_deck', 'Contraption Deck', 'Arms Depot'],
      ['sticker_sheets', 'Sticker Sheets', sheets[0]],
    ] as const) {
      const splitSection = `Deck\n1 Island\n${heading}\n199 ${name}${suffix}\nSideboard\n1 Forest\n${heading}`;
      const deck = parse(`${splitSection}\n1 ${name}${suffix}`);
      expect(deck[section]).toEqual(Array(200).fill(name));
      expect(deck.main).toEqual([{ count: 1, name: 'Island' }]);
      expect(deck.sideboard).toEqual([{ count: 1, name: 'Forest' }]);
      expect(() => parse(`${splitSection}\n2 ${name}${suffix}`)).toThrow(RangeError);
      expect(() => parse(`${heading}\n201 ${name}${suffix}`)).toThrow(RangeError);
    }

    const mixed = parse(`Attractions\n200 Clown Extruder${suffix}\nContraptions\n200 Arms Depot${suffix}`);
    expect(mixed.attraction_deck).toEqual(Array(200).fill('Clown Extruder'));
    expect(mixed.contraption_deck).toEqual(Array(200).fill('Arms Depot'));
  });

  it.each([
    ['.dck', '', '[Sideboard]'],
    ['MTGA', ' (UNF) 235', 'Sideboard'],
  ])('bounds the main deck and sideboard of an imported %s list', (_format, suffix, heading) => {
    const list = (islands: number) => `1500 Plains${suffix}\n${heading}\n${islands} Island${suffix}`;
    const deck = detectAndParseDeck(list(500));
    expect(deck.main).toEqual([expect.objectContaining({ count: 1500, name: 'Plains' })]);
    expect(deck.sideboard).toEqual([expect.objectContaining({ count: 500, name: 'Island' })]);
    expect(() => detectAndParseDeck(list(501))).toThrow(RangeError);
  });

  it('round-trips a mixed deck and the entire sheet registration in both formats', () => {
    const expected = {
      main: [{ count: 1, name: 'Island' }], sideboard: [{ count: 1, name: 'Forest' }],
      planar_deck: ['The Eon Fog'], scheme_deck: ['My Genius Knows No Bounds'],
      attraction_deck: ['Clown Extruder', 'Clown Extruder'], contraption_deck: ['Arms Depot'],
      sticker_sheets: [...sheets, sheets[0]],
    };
    for (const [exporter, parser, bracketed] of [
      [exportDeckFile, parseDeckFile, true], [exportMtgaDeck, parseMtgaDeck, false],
    ] as const) {
      const output = exporter(expected);
      const empty = exporter({ main: expected.main, sideboard: [] });
      expect(empty).toContain('1 Island');
      for (const heading of ['Attraction Deck', 'Contraption Deck', 'Sticker Sheets']) {
        expect(output.split('\n')).toContain(bracketed ? `[${heading}]` : heading);
        expect(empty).not.toContain(heading);
      }
      expect(parser(output)).toMatchObject(expected);
      expect(detectAndParseDeck(output)).toMatchObject(expected);
    }
  });

  it('preserves a sheet-only draft and defaults absent registrations to empty lists', () => {
    const text = `Sticker Sheet:\n1 ${sheets[0]}`;
    const deck = repairParsedDeck(detectAndParseDeck(text));
    expect(parsedDeckHasCards(deck)).toBe(true);
    expect(deriveImportedDeckName(text, deck)).toBe('Imported Deck');
    expect(expandParsedDeck(deck)).toMatchObject({
      attraction_deck: [], contraption_deck: [], sticker_sheets: [sheets[0]], main_deck: [], sideboard: [],
    });
    for (const content of ['', 'Attractions\nContraptions\nSticker Sheets']) {
      expect(parsedDeckHasCards(detectAndParseDeck(content))).toBe(false);
    }
  });

  it.each([
    ['.dec "SB:" lines', '4 Lightning Bolt\n20 Mountain\nSB: 3 Pyroblast'],
    ['.dec "SB:" lines with printings', '4 Lightning Bolt (STA) 42\n20 Mountain (FDN) 280\nSB: 3 Pyroblast (ICE) 213'],
    ['a counted heading', 'Deck (24)\n4 Lightning Bolt\n20 Mountain\n\nSideboard (3)\n3 Pyroblast'],
    ['a commented heading', '4 Lightning Bolt\n20 Mountain\n// Sideboard\n3 Pyroblast'],
    ['a main deck grouped by type', 'Instants (4)\n4 Lightning Bolt\n\nLands (20)\n20 Mountain\n\nSideboard (3)\n3 Pyroblast'],
    ['a main deck in unnamed groups', '4 Lightning Bolt\n\n20 Mountain\n\nSideboard\n3 Pyroblast'],
    ['groups before ".dec" lines', '4 Lightning Bolt (STA) 42\n\n20 Mountain (FDN) 280\nSB: 3 Pyroblast (ICE) 213'],
    ['grouped cards without a sideboard heading', '4 Lightning Bolt\n// Lands\n20 Mountain (FDN) 280\n\n3 Pyroblast'],
    ['a comment in the sideboard', '4 Lightning Bolt (STA) 42\n20 Mountain (FDN) 280\n\n// red hate\n3 Pyroblast (ICE) 213'],
    ['an unknown sideboard heading', 'Deck\n4 Lightning Bolt\n20 Mountain\n\nSideboard: 3 cards\n3 Pyroblast'],
    ['a commented companion in the sideboard', 'Deck\n4 Lightning Bolt\n20 Mountain\n\nSideboard\n// Companion\n1 Lurrus of the Dream-Den\n3 Pyroblast'],
    ['a blank line before a commented maybeboard', '4 Lightning Bolt (STA) 42\n20 Mountain (FDN) 280\n\n3 Pyroblast (ICE) 213\n\n// Maybeboard\n1 Shock (FDN) 1'],
    ['a maybeboard', '4 Lightning Bolt\n\nMaybeboard\n1 Shock\n\nLands\n20 Mountain\n\nSideboard\n3 Pyroblast'],
  ])('separates the main deck from the sideboard in a list with %s', (_case, content) => {
    const names = (entries: DeckEntry[]) => entries.map(({ count, name }) => `${count} ${name}`);
    const deck = detectAndParseDeck(content);
    expect(names(deck.main)).toEqual(['4 Lightning Bolt', '20 Mountain']);
    expect(names(deck.sideboard)).toEqual(['3 Pyroblast']);
  });

  it.each(['Commander (1)', '// Commander', 'Planes (1)'])('ends "%s" at the next card-type heading', (heading) => {
    const deck = detectAndParseDeck(`${heading}\n1 Akoum\nCreatures (2)\n1 Goblin Guide\n1 Goblin King\nLands (36)\n36 Mountain`);
    expect(deck.main.map((entry) => entry.name)).toEqual(['Goblin Guide', 'Goblin King', 'Mountain']);
  });

  it.each([
    'Commander (1)\n1 Atraxa\n\nRamp (1)\n1 Sol Ring\n\nDraw (1)\n1 Opt',
    '// Commander\n1 Atraxa\n// Ramp\n1 Sol Ring\n\n// Draw\n1 Opt',
    '//Main\n1 Sol Ring\n\n//Draw\n1 Opt',
    'Mainboard (2)\n1 Sol Ring\n\nDraw (1)\n1 Opt',
  ])('keeps custom groups in the main deck: %j', (content) => {
    const deck = detectAndParseDeck(content);
    expect(deck.main.map((entry) => entry.name)).toEqual(['Sol Ring', 'Opt']);
    expect(deck.sideboard).toEqual([]);
  });

  it('keeps partners apart from the main deck across a comment', () => {
    const deck = detectAndParseDeck('Commander\n1 Tymna\n// partner\n1 Thrasios\n\nDeck\n1 Opt');
    expect(deck.commander).toHaveLength(2);
    expect(deck.main.map((entry) => entry.name)).toEqual(['Opt']);
  });

  it.each(['', ' (FDN) 1'])('starts the main deck at the blank line after a leading section (printing "%s")', (suffix) => {
    for (const heading of ['Commander', 'Companion', 'Signature Spell']) {
      const deck = detectAndParseDeck(`${heading}\n1 Opt${suffix}\n\n1 Sol Ring${suffix}\n\n1 Shock${suffix}`);
      expect(deck.main.map((entry) => entry.name)).toEqual(['Sol Ring']);
      expect(deck.sideboard.map((entry) => entry.name)).toEqual(['Shock']);
    }
  });

  it('retains the implicit MTGA sideboard after the main deck', () => {
    const deck = detectAndParseDeck('Deck\n1 Island (M21) 265\n\n1 Forest (M21) 274');
    expect(deck.main[0].name).toBe('Island');
    expect(deck.sideboard[0].name).toBe('Forest');
  });
});
