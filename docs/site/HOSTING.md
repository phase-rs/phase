# Hosting Phase Site

One host runs four containers: `caddy` (TLS + path routing), `web` (built
client), `phase-site` (catalog/queue/economy/ranked/share API, SQLite) and
`phase-server` (game/lobby WebSocket backend, existing service). `phase-site`
never runs games.

## Prerequisites

- A DNS `A`/`AAAA` record for `SITE_DOMAIN` pointing at the host.
- Ports 80 and 443 reachable (Caddy obtains certificates automatically).
- Docker + the compose plugin, or a Rust toolchain + nginx for the no-Docker path.

## Build the client

From the repository root:

```sh
cd client
pnpm install --frozen-lockfile
node node_modules/vite/bin/vite.js build   # or `pnpm run build`
```

The client uses pnpm with a hoisted linker; on this workstation use the explicit
`node node_modules/vite/bin/vite.js build` command rather than `pnpm build`.
Static output lands in `client/dist`. If the SPA boots blank, check that the
build is newer than the checkout — a stale `dist` renders blank pages with 200s.

Generated data is checked in; regenerate only when the catalog changes:

```sh
node scripts/gen-format-catalog.mjs          # data/format-catalog.json -> client/src/data/formatCatalog.gen.ts
cargo test -p format-catalog -p phase-site   # catalog/rotation + service tests
```

## Start the stack

```sh
cp deploy/site/site.env.example deploy/site/site.env   # set SITE_DOMAIN
docker compose --env-file deploy/site/site.env -f deploy/site/docker-compose.yml up -d --build
docker compose --env-file deploy/site/site.env -f deploy/site/docker-compose.yml ps
curl -fsS https://$SITE_DOMAIN/health
curl -fsS https://$SITE_DOMAIN/api/rotation?weeks=1 | head -c 400
```

Everything the site container needs is baked into the image: `data/format-catalog.json`
(catalog + 150 Gatherling formats), `data/premade-decks.json`, `data/site/economy-pool.json`,
and `docs/ONBOARDING.md` (`SITE_ONBOARDING_DOC=/app/docs/ONBOARDING.md`).

## Environment

| Variable | Default | Meaning |
|---|---|---|
| `SITE_DOMAIN` | **required** | Public hostname; Caddy uses it for TLS and the site uses it for share URLs/cookies |
| `SITE_ORIGIN` | `http://127.0.0.1:8787` | Public origin for share links/OG images; set to `https://$SITE_DOMAIN` |
| `SITE_BIND` | `127.0.0.1:8787` | Listen address for `phase-site` |
| `SITE_DB` | `data/site/phase-site.sqlite3` | SQLite database file |
| `SITE_ONBOARDING_DOC` | `docs/ONBOARDING.md` | Markdown rendered at `/tutorial` |
| `SITE_COOKIE_SECURE` | unset | Set to `true` on HTTPS to add `Secure` to cookies |

## No-Docker path

```sh
cd ~/code-local/rust/phase
SITE_BIND=127.0.0.1:8787 SITE_DB=data/site/phase-site.sqlite3 \
  SITE_ONBOARDING_DOC=$PWD/docs/ONBOARDING.md SITE_ORIGIN=https://$SITE_DOMAIN \
  cargo run --release -p phase-site
```

Put an nginx/Caddy site in front: proxy `/api/*`, `/r/*`, `/tutorial`, `/health`
to `127.0.0.1:8787`, serve `client/dist` for everything else with SPA fallback
to `/index.html`. `deploy/phase-web/nginx.conf` has a ready static server config.

## Backups and restore drill

The SQLite database is the whole state. Use SQLite's online backup (safe while
the service is running):

```sh
mkdir -p /var/backups/phase-site
docker compose -f deploy/site/docker-compose.yml exec -T phase-site \
  sh -c 'sqlite3 /var/lib/phase-site/site.db ".backup /tmp/site-$(date +%F).db"'
# If sqlite3 is not in the runtime image, copy the file out and back it up on the host:
docker compose -f deploy/site/docker-compose.yml cp phase-site:/var/lib/phase-site/site.db /tmp/site.db
sqlite3 /tmp/site.db ".backup /var/backups/phase-site/site-$(date +%F).db"
```

Add the second form to cron (daily). Restore drill:

1. Stop the site container (`docker compose ... stop phase-site`).
2. Copy the chosen backup over the volume's `site.db` (also remove stale
   `site.db-wal` / `site.db-shm` from the volume).
3. Start the container; `curl -fsS https://$SITE_DOMAIN/health` returns `ok: true`.
4. Spot-check that accounts remain: sign in with a known handle, or count rows
   with `sqlite3 site.db 'select count(*) from users;'`.

## Checks after deploy

- `/play` loads with **Heirloom** selected and shows curated loaner decks. Ready formats (`heirloom`, `pauper`, `premodern`, `classic-pauper`) have
  at least 4 curated decks. `GET /api/premade-decks?format_id=classic-heirloom`
  returns `decks: []`, `ready: false`, `fallback_available: false` (no generated
  60-Mountain pile).
- Pressing **Play online** on a ready format saves the loaner as the active deck
  and joins the lobby broker's queue; the global QueueMatchPrompt hands the
  match to a PvP room (the guest uses the already-saved loaner via `&queue=1`).
  **Practice vs AI** launches `launchAiGame` immediately.
- `/api/quick-match` returns a ready format; `/api/cards` returns `free: true`
  and no gating; `/api/heirloom` returns the pinned price-cap snapshot with
  `engine_price_enforcement: false`; `/api/enjoyment` returns votes and a
  0.75–1.5× `rotation_multiplier`; `/api/universes-beyond` returns the
  generated UB card-name list (MTGJSON flag + overrides).
- On `/play`, the **Allow Universes Beyond cards** checkbox is off by default
  (non-UB instance default). Ticked is the explicit opt-in; public queues still
  pair on deck contents, not a separate queue key. The 45s wait offers **Widen
  search to any deck** beside the bot offer. Host setup and game setup start
  with Allow UB unchecked; checking it allows UB decks/filters in AI catalogs.
- `/api/rotation?weeks=1` shows 3 slots with format names and reasons, with
  Heirloom marked "House favourite — featured every other week".
- `/tutorial` is HTML with `<h1>`; `SITE_ONBOARDING_DOC` points at the baked file.
- `POST /api/auth/signup` works for optional accounts; economy endpoints remain
  for compatibility, but `/collection` is a free card library and the UI no
  longer shows packs, wildcards or crafting.
- `POST /api/share/result` gives an `r1.` URL; opening it shows `og:image` and the
  `/r/<token>/card.png` image returns `image/png`.
- Draft pick guide shows a Suggested pick and reason (no 0–10 score or grade);
  Settings → Play toggle hides it; ranked draft code paths pass `ranked` and
  never render it.

## Known limits before a public launch

- The live online queue is served by the Cloudflare Worker `phase-lobby`
  (`lobby-worker/`, Rust broker compiled to wasm) at `wss://lobby.polarisocial.xyz/ws`.
  `/var/www/phase/config.js` sets `multiplayerServerUrl` to that URL (it is not
  generated by `estate.py render`) and migrates browsers pinned to the old
  `wss://phase.polarisocial.xyz/ws` or the interim workers.dev host. The nginx
  `/ws` proxy to `phase-server` remains for compatibility only. The Worker has
  no TURN secret (`TURN_KEY_API_TOKEN`) set: `/turn-credentials` returns 503, so
  WebRTC uses direct/STUN paths and hosts behind restrictive NAT may need TURN
  configured before they can connect.
- The old phase-site queue endpoints remain for compatibility and still lack a
  table handoff.
- Online Heirloom is deliberately disabled until the engine enforces the flat
  $1.00 / 0.10 tix price cap; practice uses Legacy rules and the UI says so.
- The pinned Heirloom card list is a frozen curated-exemplar snapshot; a full
  price sync from MTGO/Scryfall is still needed to enumerate every legal card.
- Custom deck submissions are stored as JSON; engine-authoritative legality
  checking (`deck_check`) is not wired into the site queue yet, so only the
  curated premade/loaner decks are guaranteed legal.
- Economy tables/endpoints (packs, wildcards, crafting, quests) are postponed
  and hidden from the UI; `/collection` is free and ungated.
- Richman Draft and 4-seat Commander queues are not queueable; keep them as
  catalog-only entries until their rules/engine support exists.
