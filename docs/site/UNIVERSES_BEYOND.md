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

- Public queue default is **non-UB**: `only_face_no_ub` defaults to `true` if
  omitted at the site API, client store and broker. A player opts into UB by
  sending `only_face_no_ub: false` (the "Allow Universes Beyond cards" checkbox).
  A default-clean join whose deck holds UB is refused; tick Allow UB first.
- Matching is on **deck contents**, not a queue key and never splits the queue.
  A clean-seeking player matches a clean deck even when its owner never set the
  preference. A default-clean player skips a UB deck; two allow-UB players pair;
  an allow-UB clean deck can pair with a waiting UB deck.
- The user preference `universesBeyondBanned` defaults true and HostSetup /
  GameSetup / PlayPage practice start from it; UI wording is the opt-in
  **Allow Universes Beyond cards** (unchecked by default). A v44→v45 preference
  migration moves legacy stores to the new non-UB default once; an explicit
  opt-in is saved as false at v45+.
- Private rooms and bot games use the host-chosen `universes_beyond` policy
  (engine deck-validation gate): banned by default, checked Allow UB to permit.
  Joining a room does not refuse a player based on their own preference.
- If the clean-opponent wait gets long, the Play page offers **Widen search to
  any deck**; it never widens silently.
- The broker records `pref_usage` in the queue snapshot: clean-mode joins,
  matches, abandons and wait samples/ms plus `allow_ub_joins` for explicit
  opt-ins. With clean as the default, review opt-in uptake and clean wait
  behaviour after ~2 months.

## Known limit

The generated list covers whole flagged sets plus the override entries. A
crossover card in a mixed product that is not in the override file is missed
until added; the UI calls the option "without Universes Beyond cards" based on
the known list.
