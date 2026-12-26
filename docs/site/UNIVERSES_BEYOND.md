# Universes Beyond policy

A card is treated as Universes Beyond only when **all of its known printings**
are from sets MTGJSON flags `isUniversesBeyond`. A normal card reprinted in a
crossover set (Sol Ring in 40K) stays in-universe.

## Data and maintenance

- Set labels come from MTGJSON `SetList.json`; no hand-sorted set list.
- Mixed products (Secret Lair, The List) need per-card corrections:
  `data/universes-beyond-overrides.json`. Keep it small.
- Generate the compact list after a card-data refresh:

      python3 scripts/gen-universes-beyond-list.py

  It writes `data/site/universes-beyond-cards.json` (set flag + overrides).
  `phase-site` reads it at startup (`SITE_CARD_DATA` overrides the path) for
  the public queue's deck-contents check, and serves it at
  `GET /api/universes-beyond`.
- The engine runtime also applies the override file in
  `CardDatabase::is_universes_beyond`, so a correction works before an export
  rebuild.

## Queue behaviour

- Public queue: default is **any opponent**. The optional small preference
  "Only face decks without Universes Beyond cards" matches on **deck contents**;
  it is not a queue key and never splits the queue. A clean-seeking player
  matches a clean deck even when its owner never set the preference.
- Private rooms and bot games keep the host-chosen `universes_beyond` policy
  (engine deck-validation gate). Joining a room does not refuse a player based
  on their own preference; the room's rule and the deck gate decide.
- If the clean-opponent wait gets long, the Play page offers **Widen search to
  any deck**; it never widens silently.
- The broker records `pref_usage` (joins, matches, abandons, wait samples/ms)
  in the queue snapshot. Review after ~2 months; if few players use it, limit
  the option to private rooms.

## Known limit

The generated list covers whole flagged sets plus the override entries. A
crossover card in a mixed product that is not in the override file is missed
until added; the UI calls the option "without Universes Beyond cards" based on
the known list.
