# New Player Onboarding — Phase Site

Phase Site is a fan-run Magic: The Gathering play platform built around formats
you can't find elsewhere. You can be in a real queue within seconds without
owning cards or building a deck. This guide is also served at `/tutorial`.

## 1. Your first match

1. Open **Play** (`/play`). **Classic Heirloom** is the house format and the
   default selection.
2. Pick a ready format, or press **Quick Match**.
3. Press **Play online — free loaner deck**, or **Practice vs AI**.

A complete, legal, curated loaner deck is supplied for you:

- Only formats with at least **4 curated, legal loaner decks** are `ready`,
  featured, queueable or Play-now enabled. There is no generated 60-Mountain
  placeholder deck.
- Formats with fewer than 4 curated decks stay in the library for browsing,
  private games and voting; they are clearly labelled **Library · 0/4**.
- Online play uses the game server's real matchmaking (`lobby-broker` queue):
  pressing Play joins the queue with the chosen loaner saved as your active deck.
  A **Play** prompt appears when an opponent is ready.
- This instance plays **without Universes Beyond cards by default**. The small
  Play-page option **Allow Universes Beyond cards** is off by default; tick it to
  opt in. By default the public queue seeks decks with no UB cards and rooms or
  practice games you host use the engine's `universes_beyond: banned` policy.
  The public queue matches on deck contents rather than a separate queue, and a
  clean deck matches a clean-seeking player even if its owner never touched the
  setting. If the wait gets long, **Widen search to any deck** is offered
  explicitly; the search never widens silently. Private rooms use the host's
  setting, and a host can tick Allow Universes Beyond cards too.
- While waiting, **Practice vs AI while waiting** is available immediately; if
  nobody joins within ~45 seconds the button becomes a highlighted **Play a bot
  game now (queue stays open)** offer. The queue entry is never cancelled by
  starting a practice game.
- Practice vs AI starts a full local game immediately using the chosen loaner.
  Heirloom practice currently uses Legacy rules until the engine enforces the
  Heirloom price cap; online Heirloom is not enabled until then.
- You never have to open the deck builder to join a queue.

## 2. House format: Heirloom

**Classic Heirloom** is the site's house format. The pinned rules live in
`data/site/heirloom-legality.json` and are served at `GET /api/heirloom`:

- flat price cap: every non-basic card costs **$1.00 or less** (or **0.10 tix**);
  basics are exempt;
- one price snapshot per season (frozen on the date in the file), not changed
  mid-season; published Heirloom rules that used different rarity caps are not
  mixed in;
- the curated loaner decks are listed in `data/premade-decks.json`; there are 9
  Heirloom loaners covering aggro, tempo, midrange, tokens and burn.

Heirloom is labelled **House favourite** and gets a guaranteed Spotlight slot at
least every other week. A fixed **Heirloom Night** is shown on the Play page:
Thursdays at 19:00 UTC. Until the engine enforces the price cap, Heirloom online
queues stay off and practice uses Legacy rules; the UI states this explicitly.

## 3. Spotlight rotation and the fairness floor

- The featured rotation is deliberately small: 12 pool formats so players meet
  each other. The full library keeps all 165 catalog formats (including all 150
  Gatherling community formats) for browsing, private games and voting.
- Three slots per week. The week turns over Monday 00:00 UTC
  (`week_start_unix` on `/api/rotation`). The scheduler is deterministic.
- Heirloom receives a house slot every `house_interval_weeks` (2) with reason
  "House favourite — featured every other week".
- **Fairness floor:** each season is 10 weeks. If a ready, rotatable format
  collects `floor_opt_ins` (4) distinct votes during a season, it is guaranteed a
  slot in that season's rotation schedule and is marked `floor: true` with reason
  "Community floor".
- Voting is one click on the Play page and needs no account (`POST /api/interest`).
  Votes are de-duplicated per voter per season using the session or a `site_vid`
  cookie.
- Popular formats are not hidden: they live under **More formats** in the
  library, one click away.

## 4. Quick Match

`GET /api/quick-match` picks a ready format:

1. first, a format where another player is already waiting;
2. then the house format;
3. then a featured rotation format;
4. then any other ready queue.

Players can exclude formats (the Play page excludes formats the engine cannot
launch online so Quick Match always lands in a queueable format).

## 5. Draft pick suggestions

If you have never drafted before, the pick screen includes a **Suggested pick**
panel (`#draft-pick-guide`):

- it names the suggested pick and a one-line reason (for example "On-color",
  "Cheap interaction — removal or trick", "Fills your 2-drop creature gap");
- a backup card and its reason are shown without a numeric score — there is no
  0–10 grade or A–D grade in the UI;
- the heuristic still ranks internally (rarity is only a small component; cheap
  creatures and cheap interaction are weighted up), and lives in
  `client/src/services/draftPickScore.ts` (pure, deterministic, no network);
- it is advice only — you still click the card you want;
- it is on by default for new players;
- turn it off in **Settings → Play → Draft pick suggestions**;
- it is **always off in ranked drafts**, even when the setting is on.

## 6. Cards are free

Every card is available to everyone from the first minute:

- no packs, no wildcards, no crafting currency; `/collection` is a free card
  library with search and rarity filter;
- `GET /api/cards` lists every card with `"free": true`; there is no card-gating
  and no account required to browse;
- accounts are optional and exist for ranked queues, leaderboards, friends and
  challenge links.

## 7. Enjoyment feedback and rotation weights

After roughly one match in five (and never on instant concessions), the result
screen may show one non-blocking question beside Rematch:

**"Would you play this format again?"** → Yes / Maybe / No / Skip.

- Rematch is never blocked; Skip dismisses it.
- Only matches lasting at least 3 turns ask.
- One rating per player per format per match (`UNIQUE(format_id, match_id,
  voter)`); `POST /api/enjoyment` records it without an account.
- Winner and loser averages are combined **equally** (not a raw average), then
  smoothed: `(points + 10 × site average) / (responses + 10)`, with Yes = 1,
  Maybe = 0.5, No = 0 and site average 0.5. This stops a handful of votes from
  topping or burying a format.
- The resulting `rotation_multiplier` stays between **0.75× and 1.5×** with a
  neutral value of 1.0 at 0.5; `GET /api/enjoyment?format_id=...` exposes votes,
  averages and the multiplier.

## 8. Accounts, Ranked, Universes Beyond, share

- No account is needed to join a queue, browse cards or share a result. Ranked
  queues for Standard, Pioneer and Modern use placement games (5 per queue),
  Bronze–Mythic tiers, MMR decay and 10-week seasons.
- The Play page's public queue is non-UB by default and pairs on deck contents;
  the **Allow Universes Beyond cards** checkbox opts a player into UB decks
  (no queue split). Private rooms and bot games keep the host-chosen engine
  policy, non-UB by default. Data and telemetry notes:
  `docs/site/UNIVERSES_BEYOND.md`.
- **Share a result** creates a self-contained `r1.` link with an OG/Twitter card
  and a 1200×630 PNG (`/r/<token>` and `/r/<token>/card.png`).

## 9. Legal note

Phase Site is an unofficial fan-made project, not affiliated with or endorsed by
Wizards of the Coast. Magic: The Gathering is a trademark of Wizards of the Coast.
There are no card or pack sales, and no WotC logos or official art assets are
shipped in this repository. Card data is from MTGJSON. See `docs/site/LEGAL.md`.
