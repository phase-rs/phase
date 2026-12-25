# Legal & Fan-Content Notes — Phase Site

Phase Site is an **unofficial, fan-made** play platform for Magic: The Gathering.

- **No affiliation.** This project is not affiliated with, sponsored by, or
  endorsed by Wizards of the Coast. Magic: The Gathering, its set names and its
  card names are trademarks of Wizards of the Coast, used only for nominative
  identification of formats and cards.
- **No official assets.** The repository and generated share cards ship no WotC
  logos, card art, frames, symbols or other official assets. Share-result OG cards
  are original bitmap artwork produced by the service (plain typography, no card
  images). The site name and branding are this project's own.
- **No sales.** No cards, packs, decks, accounts, cosmetics or currency are sold.
  There is no real-money store, no randomized paid rewards and no cash-out. Any
  donations go to hosting costs only and buy no in-game advantage.
- **Card data.** Card names, set metadata, rarities and prices come from
  [MTGJSON](https://mtgjson.com) (public card data). MTGJSON is used unmodified
  as a data source; its own terms apply to that data.
- **Licences.** The upstream `phase-rs/phase` code is used under its MIT AND
  Apache-2.0 licence; those files and notices are preserved. Changes in this
  repository remain under the same MIT OR Apache-2.0 terms.

## Privacy summary

- Accounts need only a **handle and password** (password stored as an Argon2 hash).
  No email address is requested or stored.
- Sessions use an opaque token in the `site_session` HttpOnly cookie (180 days),
  hashed at rest. Anonymous visitors get a random `site_vid` cookie used for
  interest-vote de-duplication and anonymous queue identity.
- Stored gameplay data: match reports and counters, collection/wildcards/packs,
  quest progress, ranked ratings and season profiles, interest votes, queue entries,
  friendships and challenge links.
- No third-party analytics or ad trackers are included by this service.
- Back up and delete a player's data with the SQLite backup/runbook in
  `docs/site/HOSTING.md`; `DELETE` of their `users` row cascades (or remove their
  sessions and rows) when asked.

## Open-source attribution

- `phase-rs/phase` — MIT AND Apache-2.0 (see `LICENSE`, `LICENSE-APACHE`)
- `format-catalog`, `phase-site`, and site client pages added here — MIT OR Apache-2.0
- MTGJSON — card data source
- `font8x8` — MIT (share-card bitmap font)
- Rust crates listed in `Cargo.lock` and npm packages in `client/pnpm-lock.yaml`
  retain their own licences.
