import { generateProtocolVersions, protocolGenerationPlugin } from "./protocol-generation";
import { execSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import wasm from "vite-plugin-wasm";
import { VitePWA } from "vite-plugin-pwa";
import { compression } from "vite-plugin-compression2";
import { resolveMultiplayerServerUrls } from "./src/config/multiplayerServerUrls";
import { resolveTurnCredentialsUrl } from "./src/config/turnCredentials";
import { localeArtShardFamilies, printingsShardFamilyWidth, type LocaleArtShardFamilies } from "./src/services/printingsShard";
import { OPTIONAL_ASSETS_DIR } from "./src/pwa/optionalAssets";
import { UI_STYLES } from "./src/uiStyle/uiStyle";
import type { Plugin } from "vite";

generateProtocolVersions();



// wasm-bindgen emits `import * as importN from "env"` for WASM host-environment
// imports (LLVM intrinsics). These are provided at instantiation time by the JS
// glue code and are never loaded as ES modules. Resolve them to an empty shim
// so Vite's import analysis doesn't error on the bare "env" specifier.
function wasmEnvShim(): Plugin {
  const VIRTUAL_ID = "\0wasm-env-shim";
  return {
    name: "wasm-env-shim",
    enforce: "pre",
    resolveId(id) {
      if (id === "env") return VIRTUAL_ID;
    },
    load(id) {
      if (id === VIRTUAL_ID) return "export default {};";
    },
  };
}

// wasm-bindgen's web glue defaults to `new URL("engine_wasm_bg.wasm",
// import.meta.url)`. Vite recognizes that static URL and emits the WASM asset
// even when every caller supplies an R2 URL explicitly. For external builds,
// replace only that generated fallback with the build-time URL so Rollup has no
// local engine WASM asset to emit. Without ENGINE_WASM_URL this plugin leaves
// the generated glue untouched, preserving local/self-hosted behavior.
function externalEngineWasm(): Plugin {
  const engineGlue = path.resolve(__dirname, "src/wasm/engine_wasm.js");
  const bundledWasmUrl = "new URL('engine_wasm_bg.wasm', import.meta.url)";
  return {
    name: "external-engine-wasm",
    apply: "build",
    transform(code, id) {
      if (!process.env.ENGINE_WASM_URL || id !== engineGlue) return;
      if (!code.includes(bundledWasmUrl)) {
        this.error(
          "engine_wasm.js no longer contains the expected wasm-bindgen fallback URL",
        );
      }
      return {
        code: code.replace(bundledWasmUrl, "__ENGINE_WASM_URL__"),
        map: null,
      };
    },
  };
}

// mana-font ships a legacy @font-face (eot/woff/ttf/svg) for BOTH the "Mana"
// glyph family AND an unused "MPlantin" text family. Imported verbatim, Vite
// emits every referenced url() — ~3.4 MB of fonts (a 1.8 MB SVG among them,
// plus the whole unused MPlantin family) into the web dist AND the Tauri
// bundle, when the only asset any `.ms-*` class needs is the 187 KB woff2 the
// vendored CSS never references. Rewrite that one stylesheet at build time to a
// single woff2-only @font-face for "Mana" and drop the rest, so exactly one
// font file is emitted. Keeps the npm package as the source of truth for the
// glyph classes (no vendored copy, updates on version bump). enforce:"pre" so
// this runs before Vite's CSS plugin resolves url()s into emitted assets.
function trimManaFont(): Plugin {
  return {
    name: "trim-mana-font",
    enforce: "pre",
    transform(code, id) {
      if (!id.replace(/\\/g, "/").endsWith("mana-font/css/mana.css")) return;
      const classes = code.replace(/@font-face\s*\{[^}]*\}/g, "");
      const woff2Face =
        '@font-face{font-family:"Mana";' +
        'src:url("../fonts/mana.woff2") format("woff2");' +
        "font-weight:normal;font-style:normal;}\n";
      return { code: woff2Face + classes, map: null };
    },
  };
}

function gitHash(): string {
  try {
    return execSync("git rev-parse --short HEAD").toString().trim();
  } catch {
    return "dev";
  }
}

function workspaceVersion(): string {
  try {
    const toml = readFileSync(path.resolve(__dirname, "../Cargo.toml"), "utf-8");
    const match = toml.match(/^version\s*=\s*"([^"]+)"/m);
    return match?.[1] ?? "0.0.0";
  } catch {
    return "0.0.0";
  }
}

/**
 * Prefix width of the per-oracle printings shard family: the partition of
 * `scryfall-printings.json` by the lowercase prefix of each oracle id that
 * `scripts/gen-scryfall-printings.sh` emits beside the full catalog. The
 * family's `scryfall-printings-shard-<prefix>.json` entries in data-files.json
 * are the one declaration of this width; the generator reads it from there too.
 * Fails closed unless the family lists every lowercase hex prefix of one width
 * exactly once (see `printingsShardFamilyWidth`).
 */
function printingsShardPrefixWidth(manifest: readonly string[]): number {
  const width = printingsShardFamilyWidth(manifest);
  if (width === null) {
    throw new Error(
      "data-files.json must list scryfall-printings-shard-<prefix>.json for every lowercase hex prefix of one width",
    );
  }
  return width;
}

/**
 * The per-locale card-art shard families (`scryfall-images.v2.<lng>.shard-<prefix>.json`,
 * projected from each locale's whole map by `scripts/gen-scryfall-locale-images.sh`)
 * as data-files.json declares them: their locales and their one prefix width.
 * Fails closed unless every listed locale's family is complete at one shared
 * width (see `localeArtShardFamilies`).
 */
function localeArtShards(manifest: readonly string[]): LocaleArtShardFamilies {
  const families = localeArtShardFamilies(manifest);
  if (families === null) {
    throw new Error(
      "data-files.json must list scryfall-images.v2.<lng>.shard-<prefix>.json for every lowercase hex prefix of one width, the same width for every locale",
    );
  }
  return families;
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * The Workbox route for a shard family served at `template` (`{prefix}` is the
 * shard key, `{lng}` a locale): its file pattern is the template's last
 * segment, so the route matches exactly the URLs the client fetches. Workbox
 * accepts a cross-origin RegExp match only at index 0 of the href, so a data
 * host gets an anchored branch (`new URL(".", template)` drops the file
 * segment and normalizes the host); the unanchored branch serves the
 * same-origin path (dev, Tauri, a build without a data base).
 */
function shardFamilyRoute(template: string, width: number): RegExp {
  const file = escapeRegExp(template.slice(template.lastIndexOf("/") + 1))
    .replace("\\{lng\\}", "[a-z]{2}")
    .replace("\\{prefix\\}", `[0-9a-f]{${width}}`) + "$";
  return new RegExp(
    (/^https?:\/\//i.test(template) ? `^${escapeRegExp(new URL(".", template).href)}${file}|` : "") + `\\/${file}`,
  );
}

// Single source of truth: ../data-files.json lists every shared JSON the
// frontend fetches at runtime. Generate one `__<NAME>_URL__` define per
// filename so adding a new file is one line in data-files.json + one line
// in vite-env.d.ts. The same manifest drives the upload + verify loops in
// .github/workflows/{deploy,release}.yml — see those files.
//
// Resolution: at deploy time, set DATA_BASE_URL to the R2 prefix; defines
// resolve to `${BASE}/<filename>`. Local dev with no env defaults to
// site-root paths.
function dataFilesManifest(): string[] {
  return JSON.parse(readFileSync(path.resolve(__dirname, "../data-files.json"), "utf-8")) as string[];
}

// `__CARD_DATA_URL__` is NOT manifest-driven — the WASM bundle is pinned to
// a content-addressed `card-data-<hash>.json` URL via CARD_DATA_URL at build
// time (see release.yml / deploy.yml). That hashed file lives on R2 only;
// uploading an additional non-hashed `card-data.json` to R2 would be dead
// weight since no frontend code fetches it. Local dev falls back to the
// public/ copy served at `/card-data.json` (also used by Tauri bundles and
// phase-server via `data/card-data.json`).
function dataFileDefines(
  mode: string,
  buildHash: string,
  manifest: readonly string[],
  localeArt: LocaleArtShardFamilies,
): Record<string, string> {
  // Bridge a gitignored repo-root .env into build-time defines for local dev.
  // Vite does not auto-populate process.env from .env files, so without this the
  // __SUPABASE_*__ tokens would never resolve from a .env. CI/deploy sets these
  // as real env vars, which take precedence over any .env entry.
  const fileEnv = loadEnv(mode, path.resolve(__dirname, ".."), "");
  const envVar = (name: string): string =>
    process.env[name] ?? fileEnv[name] ?? "";
  const base = process.env.DATA_BASE_URL || "";
  const multiplayerServers = resolveMultiplayerServerUrls(envVar);
  const defines: Record<string, string> = {
    __APP_VERSION__: JSON.stringify(workspaceVersion()),
    __BUILD_HASH__: JSON.stringify(buildHash),
    // Preview deployment stamps this with the fingerprint of its signed native
    // engine artifact. Local and release builds intentionally compile it as
    // `undefined`, which keeps preview native routing on the WASM fallback.
    __ENGINE_FINGERPRINT__: process.env.ENGINE_FINGERPRINT
      ? JSON.stringify(process.env.ENGINE_FINGERPRINT)
      : "undefined",
    // Release/staging builds pin the engine binary to an immutable R2 object.
    // Keep the local bundled WASM fallback when this is unset (dev, Tauri, and
    // self-hosted builds).
    __ENGINE_WASM_URL__: process.env.ENGINE_WASM_URL
      ? JSON.stringify(process.env.ENGINE_WASM_URL)
      : "undefined",
    __AUDIO_BASE_URL__: JSON.stringify(process.env.AUDIO_BASE_URL || ""),
    __GIT_REPO_URL__: JSON.stringify("https://github.com/phase-rs/phase"),
    __PREVIEW_SITE_URL__: JSON.stringify("https://preview.phase-rs.dev"),
    __RELEASE_SITE_URL__: JSON.stringify("https://phase-rs.dev"),
    // Channel-scoped official lobby (deploy.yml points preview at its own
    // broker). DEFAULT falls back to the RESOLVED official value, not the
    // hardcoded constant — chaining to the constant would leave DEFAULT on
    // production while OFFICIAL moved to preview, and serverDetection.ts keys
    // "is this a self-hosted build?" off DEFAULT !== OFFICIAL. That mismatch
    // would prepend a bogus self-hosted preset holding the production URL and
    // make it SERVER_PRESETS[0] — i.e. the default pick would become the one
    // lobby a preview client cannot handshake with.
    __OFFICIAL_MULTIPLAYER_SERVER_URL__: JSON.stringify(multiplayerServers.official),
    __DEFAULT_MULTIPLAYER_SERVER_URL__: JSON.stringify(multiplayerServers.buildDefault),
    // Self-hosted builds may mint short-lived TURN credentials from their own
    // endpoint. Keep the official endpoint as the compatibility default.
    __TURN_CREDENTIALS_URL__: JSON.stringify(
      resolveTurnCredentialsUrl(process.env.TURN_CREDENTIALS_URL),
    ),
    // True only for tagged production releases (release.yml sets RELEASE_BUILD).
    // The staging deploy (deploy.yml) is also a production Vite build, so we
    // cannot key off import.meta.env.PROD — that would surface the "try the
    // preview" link on the preview site itself. dev + staging → false (hidden);
    // tagged release → true (shown).
    __IS_RELEASE_BUILD__: JSON.stringify(process.env.RELEASE_BUILD === "true"),
    // True only for the preview deploy (deploy.yml stamps ENGINE_FINGERPRINT;
    // PREVIEW_BUILD is also accepted as an explicit override). Gates showing
    // the commit hash next to the version in the UI.
    __IS_PREVIEW_BUILD__: JSON.stringify(
      process.env.PREVIEW_BUILD === "true" || Boolean(process.env.ENGINE_FINGERPRINT),
    ),
    // Supabase cloud-sync config. Anon key is public by design (RLS is the
    // access control), so it ships in the bundle. Empty when unset → cloud sync
    // is disabled, leaving file backup as the only data-portability path. This
    // keeps self-hosted builds working with no Supabase account.
    __SUPABASE_URL__: JSON.stringify(envVar("SUPABASE_URL")),
    __SUPABASE_ANON_KEY__: JSON.stringify(envVar("SUPABASE_ANON_KEY")),
    // First-party telemetry ingest endpoint (lobby-worker `POST /telemetry`).
    // Empty when unset (local dev, self-hosted builds) → the telemetry module
    // compiles to a permanent no-op and nothing is ever sent anywhere.
    __TELEMETRY_URL__: JSON.stringify(process.env.TELEMETRY_URL || ""),
    __CARD_DATA_URL__: JSON.stringify(process.env.CARD_DATA_URL || "/card-data.json"),
    // Operator status message. Deliberately NOT manifest-driven: the deploy
    // workflow's upload loop reads data-files.json and (a) hard-errors when a
    // listed file was not generated into client/public/, and (b) re-uploads
    // whatever it finds on EVERY deploy — which would clobber a live status
    // message the maintainer published out of band. It is published and cleared
    // by scripts/publish-status.sh alone; no CI job ever touches the object.
    // Same explicit, non-manifest shape as __CARD_DATA_URL__ above.
    __STATUS_URL__: JSON.stringify(base ? `${base}/status.json` : "/status.json"),
    // Per-locale content-i18n sidecar URL template ({lng} replaced at runtime).
    // The sidecars are listed in data-files.json, so on deploy they are uploaded
    // to `${DATA_BASE_URL}/card-data.<lng>.json` and stripped from the Pages
    // bundle — this template must point there, mirroring the manifest files. With
    // no DATA_BASE_URL (local dev, Tauri offline) it resolves to the site-root
    // copy in public/. A missing sidecar (404) degrades to English per-field
    // (see ensureCardLocale). An explicit env override still wins.
    __CARD_DATA_LOCALE_URL_TEMPLATE__: JSON.stringify(
      process.env.CARD_DATA_LOCALE_URL_TEMPLATE ||
        (base ? `${base}/card-data.{lng}.json` : "/card-data.{lng}.json"),
    ),
    // Per-oracle locale card-art shard URL template ({lng} and {prefix}
    // replaced at runtime: the locale, then the shard key of an oracle id) and
    // the families' one prefix width. Like the printings template below it is
    // derived from the data base with no env override, so a build without
    // DATA_BASE_URL (local dev, Tauri, the manual Pages deploy) reads the
    // shards from the site root, where that build ships them.
    __SCRYFALL_IMAGES_LOCALE_SHARD_URL_TEMPLATE__: JSON.stringify(
      `${base}/scryfall-images.v2.{lng}.shard-{prefix}.json`,
    ),
    __SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__: JSON.stringify(localeArt.width),
    // The locales those shard families are declared for (`localeArt.locales`).
    // The client reads card art only for these. Every other language, English
    // and a UI language whose art is not published (such as `pl`), keeps
    // English art and reads nothing, so a host that answers a missing file
    // with its index page is never asked for one.
    __SCRYFALL_IMAGES_LOCALE_SHARD_LOCALES__: JSON.stringify(localeArt.locales),
    // Per-oracle printings shard URL template ({prefix} replaced at runtime by
    // the shard key of an oracle id) and the family's prefix width. The shards
    // are explicit data-files.json entries, so they share the manifest's
    // upload/verify/strip lifecycle, and the loop below still mints their
    // per-file `__SCRYFALL_PRINTINGS_SHARD_<P>_URL__` tokens like the locale
    // tokens; the client reaches the family through this template instead.
    __SCRYFALL_PRINTINGS_SHARD_URL_TEMPLATE__: JSON.stringify(
      `${base}/scryfall-printings-shard-{prefix}.json`,
    ),
    __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__: JSON.stringify(printingsShardPrefixWidth(manifest)),
  };
  for (const filename of manifest) {
    // "card-names.json" → "__CARD_NAMES_URL__"; "card-data.de.json" →
    // "__CARD_DATA_DE_URL__". Collapse both "-" and "." so dotted locale
    // sidecars don't yield a dotted (member-expression) define key. The
    // content-i18n code reads these via the {lng} template above, not the
    // per-file token, but every manifest entry still gets a valid token.
    const token = `__${filename.replace(/\.json$/, "").replace(/[.-]/g, "_").toUpperCase()}_URL__`;
    defines[token] = JSON.stringify(`${base}/${filename}`);
  }
  return defines;
}

function offlineShellMarker(buildHash: string): Plugin {
  const filename = `offline-shell-${buildHash}.json`;
  return {
    name: "offline-shell-marker",
    apply: "build",
    generateBundle() {
      this.emitFile({
        type: "asset",
        fileName: filename,
        source: JSON.stringify({ build: buildHash }),
      });
    },
  };
}

/** `/build.json`: the deployed build's identity, fetched network-only by the Discord-link version gate. */
function buildManifest(buildHash: string): Plugin {
  return {
    name: "build-manifest",
    apply: "build",
    generateBundle() {
      this.emitFile({ type: "asset", fileName: "build.json", source: JSON.stringify({ build: buildHash }) });
    },
  };
}

/** Font families only the optional interface styles use (`src/uiStyle/styles/*.ts`). */
const UI_STYLE_FONTS = [
  "anton",
  "saira-condensed",
  "oxanium",
  "jersey-10",
  "jersey-15",
  "jacquard-24",
  "grenze-gotisch",
  "dotgothic16",
];

/**
 * The optional interface styles' own stylesheets and scripts are built into one
 * folder, so the service worker can leave them out of the download every player
 * gets. Vite names a stylesheet after its chunk and says no more about one that
 * several styles share, so that chunk is given a name to go by.
 */
const UI_STYLE_SHARED = "ui-style-shared";
const UI_STYLE_SHEETS = new Set([UI_STYLE_SHARED, ...UI_STYLES].map((name) => `${name}.css`));
const uiStyleShared = /\/src\/uiStyle\/styles\/base\.css|\/@fontsource\/saira-condensed\//;
const uiStyleEntry = /\/src\/uiStyle\/(?:styles\/\w+\.ts|ArcadeHomeMenu\.tsx|UiStyleLayer\.tsx)$/;

const uiStyleOutput = {
  manualChunks: (id: string) => (uiStyleShared.test(id.replace(/\\/g, "/")) ? UI_STYLE_SHARED : undefined),
  chunkFileNames: ({ name, facadeModuleId }: { name: string; facadeModuleId: string | null }) =>
    `${name === UI_STYLE_SHARED || uiStyleEntry.test(facadeModuleId?.replace(/\\/g, "/") ?? "") ? OPTIONAL_ASSETS_DIR : "assets"}/[name]-[hash].js`,
  assetFileNames: ({ names }: { names: string[] }) =>
    `${names.some((name) => UI_STYLE_SHEETS.has(name)) ? OPTIONAL_ASSETS_DIR : "assets"}/[name]-[hash][extname]`,
};

export default defineConfig(({ mode }) => {
  const buildHash = gitHash();
  const manifest = dataFilesManifest();
  const localeArt = localeArtShards(manifest);
  const define = dataFileDefines(mode, buildHash, manifest, localeArt);
  const singletonUrl = JSON.parse(define.__SCRYFALL_PRINTINGS_SINGLETONS_URL__) as string;
  const dataJsonPattern =
    /(?:^https:\/\/data\.phase-rs\.dev\/(?:staging\/)?|\/)(scryfall-data|scryfall-printings(?:-singletons)?|scryfall-token-images|scryfall-sets|card-names|card-data-meta|set-list|decks|draft-pools|coverage-data|coverage-summary)\.json$/;
  const singletonRoute = /^https?:\/\//i.test(singletonUrl)
    ? `^${escapeRegExp(new URL(singletonUrl).href)}$|`
    : "";
  const shardTemplate = JSON.parse(define.__SCRYFALL_PRINTINGS_SHARD_URL_TEMPLATE__) as string;
  const shardPrefixWidth = JSON.parse(define.__SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__) as number;
  const shardRoute = shardFamilyRoute(shardTemplate, shardPrefixWidth);
  const localeArtShardTemplate = JSON.parse(define.__SCRYFALL_IMAGES_LOCALE_SHARD_URL_TEMPLATE__) as string;
  const localeArtShardRoute = shardFamilyRoute(localeArtShardTemplate, localeArt.width);
  const offlineShellMarkerFilename = `offline-shell-${buildHash}.json`;

  return {
  resolve: {
    alias: {
      "@wasm/engine": path.resolve(__dirname, "src/wasm/engine_wasm"),
      "@wasm/draft": path.resolve(__dirname, "src/wasm/draft_wasm"),
    },
  },
  plugins: [protocolGenerationPlugin(),
    wasmEnvShim(),
    externalEngineWasm(),
    trimManaFont(),
    offlineShellMarker(buildHash),
    buildManifest(buildHash),
    react(),
    tailwindcss(),
    wasm(),
    // NOTE: no `topLevelAwait()`. `build.target` is `esnext`, which emits and
    // runs top-level await natively, and no source module has one — so the
    // plugin transformed nothing useful. It DID wrap every chunk containing a
    // dynamic `import()`, deferring that chunk's exports into a `__tla`
    // microtask while leaving its *untransformed* importers un-awaited (it
    // seeds propagation only from chunks with a *real* top-level await, so an
    // importer with no TLA and no dynamic import of its own is never wrapped
    // and never awaits). Such an importer reading a deferred export at
    // module-evaluation time saw `undefined` and threw, killing the whole lazy
    // route — see #7583.
    VitePWA({
      registerType: "autoUpdate",
      manifest: false, // Use public/manifest.json
      includeAssets: ["**/*.mp3", "**/*.m4a", "token-art/*.webp"],
      workbox: {
        additionalManifestEntries: [{ url: `/${offlineShellMarkerFilename}`, revision: buildHash }],
        ignoreURLParametersMatching: [/^utm_/, /^fbclid$/, /^phase-precache-probe$/],
        maximumFileSizeToCacheInBytes: 15 * 1024 * 1024,
        // Workbox's default globPatterns (`**/*.{js,wasm,css,html}`) omit fonts,
        // so the hashed self-hosted webfonts (@fontsource-variable/* and
        // mana-font, all emitted as .woff2) are bundled but never precached —
        // they'd 404 offline. Extend the default generically to cover every
        // font family's woff2 (no per-font special case). The .wasm engine/draft
        // bundles are still handled by their dedicated runtimeCaching rules
        // below via globIgnores.
        globPatterns: ["**/*.{js,wasm,css,html,woff2}"],
        // changelog{,-meta}.json are committed to public/ but stripped from the
        // Pages bundle on deploy (manifest-driven rm in deploy.yml/release.yml)
        // and served from R2. The precache manifest is generated BEFORE that
        // strip, so without ignoring them Workbox would precache files that 404
        // at SW-install time. They're fetched at runtime via the rules below.
        globIgnores: [
          "**/engine_wasm_bg-*.wasm",
          "**/draft_wasm_bg-*.wasm",
          "**/changelog.json",
          "**/changelog-meta.json",
          // config.js is per-deployment: a self-hoster serves their own copy
          // over the placeholder shipped in the bundle. `.js` is in
          // globPatterns, so precaching it would pin the BUILD-TIME copy for
          // every client that already has a service worker, and the deployed
          // one would never be read. Same mechanism as the wasm entries above:
          // the runtime rule below fetches it from the network instead.
          "**/config.js",
          // The optional interface styles and their lettering. A player on the
          // default look never needs them, so each file is cached when a style
          // first asks for it.
          `**/${OPTIONAL_ASSETS_DIR}/**`,
          ...UI_STYLE_FONTS.map((font) => `**/${font}-*.woff2`),
        ],
        runtimeCaching: [
          {
            // A RegExp, not a function: Workbox writes functions into the
            // service worker as text, where the font list would not exist.
            urlPattern: new RegExp(`/(?:${OPTIONAL_ASSETS_DIR}/[^/]+\\.(?:js|css)|(?:${UI_STYLE_FONTS.join("|")})-[^/]*\\.woff2)$`),
            handler: "CacheFirst",
            options: {
              cacheName: "ui-style",
              expiration: { maxEntries: 160, maxAgeSeconds: 31536000 },
            },
          },
          {
            // The deployment's /config.js (see the globIgnores entry above).
            // NetworkFirst reads the deployed copy whenever the network
            // answers, and falls back to the last copy seen only when it does
            // not. Without that fallback an offline start loses the
            // deployment's settings for the whole page — including the
            // Supabase project cloud sync signs in to once connectivity
            // returns — and runs on the build-time defaults instead.
            urlPattern: ({ sameOrigin, url }) => sameOrigin && url.pathname === "/config.js",
            handler: "NetworkFirst",
            options: {
              cacheName: "deployment-config",
              expiration: { maxEntries: 1 },
            },
          },
          {
            // Tiny constant-size "what's new" pointer fetched on every app load
            // to drive the unread dot. StaleWhileRevalidate serves the cached
            // copy instantly (and offline) while refreshing in the background,
            // so the dot reflects the latest deploy on the NEXT load — never
            // blocking startup on a network round-trip.
            urlPattern: /changelog-meta\.json$/,
            handler: "StaleWhileRevalidate",
            options: {
              cacheName: "changelog-meta",
              expiration: { maxEntries: 1, maxAgeSeconds: 2592000 },
            },
          },
          {
            // Full changelog, lazy-loaded only when the user opens the modal.
            // NetworkFirst prefers fresh entries but falls back to the cached
            // copy after a short timeout (slow network) or when offline, so the
            // modal always renders the last-seen list rather than hanging.
            urlPattern: /changelog\.json$/,
            handler: "NetworkFirst",
            options: {
              cacheName: "changelog-full",
              networkTimeoutSeconds: 3,
              expiration: { maxEntries: 1, maxAgeSeconds: 2592000 },
            },
          },
          {
            // Workbox accepts cross-origin RegExpRoute matches only when they
            // begin at index 0. The anchored R2 branch covers production and
            // staging uploads; the existing unanchored branch preserves
            // same-origin bundled-WASM behavior.
            urlPattern:
              /(?:^https:\/\/data\.phase-rs\.dev\/(?:staging\/)?wasm\/engine_wasm_bg-.*\.wasm$|engine_wasm_bg-.*\.wasm$)/,
            handler: "CacheFirst",
            options: {
              cacheName: "engine-wasm",
              expiration: { maxEntries: 2, maxAgeSeconds: 2592000 },
            },
          },
          {
            urlPattern: /draft_wasm_bg-.*\.wasm$/,
            handler: "CacheFirst",
            options: {
              cacheName: "draft-wasm",
              expiration: { maxEntries: 2, maxAgeSeconds: 2592000 },
            },
          },
          {
            // Production publishes card data as a content-addressed
            // `card-data-<hash>.json` on R2 (see deploy.yml); local dev and
            // Tauri serve a plain `card-data.json`. Match both — the earlier
            // `/card-data\.json$/` pattern silently missed the hashed
            // production URL, so the SW never cached the card database.
            // Content addressing makes the file immutable: `CacheFirst` is
            // correct, mirroring the hashed WASM-bundle rules above.
            urlPattern: /card-data(-[0-9a-f]+)?\.json$/,
            handler: "CacheFirst",
            options: {
              cacheName: "card-database",
              expiration: { maxEntries: 1, maxAgeSeconds: 2592000 },
            },
          },
          {
            // Per-locale content-i18n sidecars (`card-data.<lng>.json`) fetched
            // from R2 (or public/ in dev/Tauri). The card-database pattern above
            // does NOT match the `.<lng>.` infix, so these need their own rule.
            // They are mutable (regenerated each deploy), so StaleWhileRevalidate
            // serves the cached copy instantly — and offline — while refreshing
            // in the background, giving non-English PWA users offline card text.
            urlPattern: /card-data\.[a-z]{2}\.json$/,
            handler: "StaleWhileRevalidate",
            options: {
              cacheName: "card-locale-sidecars",
              expiration: { maxEntries: 6, maxAgeSeconds: 2592000 },
            },
          },
          {
            urlPattern: /^https:\/\/data\.phase-rs\.dev\/audio\//,
            handler: "CacheFirst",
            options: {
              cacheName: "audio-r2",
              expiration: { maxEntries: 50, maxAgeSeconds: 2592000 },
            },
          },
          {
            // Per-oracle printings shards (`scryfall-printings-shard-<prefix>.json`).
            // Mutable like the data-json files below — regenerated each deploy
            // and served `max-age=60, must-revalidate` — so StaleWhileRevalidate.
            // They get their own cache because data-json's `maxEntries: 12`
            // equals the number of names its pattern lists, so shards stored
            // there would evict those siblings; `maxEntries` here equals the
            // family size so every shard can stay available offline. The
            // anchored branch follows the singleton-route reasoning: Workbox
            // requires a cross-origin match at index 0 of the href.
            urlPattern: shardRoute,
            handler: "StaleWhileRevalidate",
            options: {
              cacheName: "printings-shards",
              expiration: { maxEntries: 16 ** shardPrefixWidth, purgeOnQuotaError: true },
            },
          },
          {
            // Per-oracle locale card-art shards
            // (`scryfall-images.v2.<lng>.shard-<prefix>.json`). Mutable like the
            // printings shards (regenerated each deploy), so
            // StaleWhileRevalidate. Their own cache: `maxEntries` equals every
            // locale's family together, so a user's own language stays
            // available offline beside any other they visit, and the
            // printings-shards and data-json caches keep their own bounds. This
            // cache is what keeps a non-English PWA user's card art localized
            // offline: the precache glob covers only js/wasm/css/html/woff2, and
            // the data-json rule lists no shard. Anchoring follows
            // `shardFamilyRoute`.
            urlPattern: localeArtShardRoute,
            handler: "StaleWhileRevalidate",
            options: {
              cacheName: "card-art-locale-shards",
              expiration: { maxEntries: 16 ** localeArt.width * localeArt.locales.length, purgeOnQuotaError: true },
            },
          },
          {
            // Remaining data-manifest JSONs (Scryfall lookup maps, precon
            // decks, draft pools, coverage, set metadata) — served from R2 in
            // production, site-root in dev/Tauri; the pattern matches both.
            // R2 serves `max-age=60, must-revalidate` with ETags, so the
            // StaleWhileRevalidate background refresh is a 304 revalidation,
            // not a re-download — the cached copy serves instantly and
            // offline, mirroring the card-locale-sidecars reasoning. This keeps
            // the image-URL lookup layer (scryfall-data.json) available offline.
            // Workbox requires a match at index zero for cross-origin requests.
            urlPattern: new RegExp(singletonRoute + dataJsonPattern.source),
            handler: "StaleWhileRevalidate",
            options: {
              cacheName: "data-json",
              expiration: { maxEntries: 12, purgeOnQuotaError: true },
            },
          },
          {
            // Same-origin deck feeds fetched by the home dashboard
            // (see src/data/feedRegistry.ts). Mutable — regenerated
            // periodically — so prefer the network and retain the cached copy
            // only as an offline fallback. StaleWhileRevalidate returned an
            // old feed to startup while refreshing it in the background,
            // allowing default catalogs to differ between active clients.
            urlPattern: /\/feeds\/[^/]+\.json$/,
            handler: "NetworkFirst",
            options: {
              cacheName: "deck-feeds",
              expiration: { maxEntries: 16 },
            },
          },
          // NOTE: Scryfall card imagery (cards/backs/svgs.scryfall.io) is
          // intentionally NOT runtime-cached here. A CacheFirst rule forces the
          // SW to re-fetch <img> requests in CORS mode (needed to avoid opaque-
          // response quota padding), and that broke every mana pip and card
          // back in production: edge-cached Scryfall variants (svgs/backs are
          // served from the Cloudflare edge with `vary: Origin`) get handed to
          // the SW's cors fetch without an `access-control-allow-origin` header,
          // failing the CORS check. Plain no-cors <img> loading (opaque, no CORS
          // check) is the long-standing, working behavior. Re-introducing an
          // offline image cache requires first giving EVERY Scryfall <img> a
          // consistent crossOrigin="anonymous" so page and SW never create
          // colliding cache variants. See the #4822 (introduced) / #4855
          // (credentials patch) incident before re-adding.
          {
            // Installed images are committed directly to this Cache Storage
            // bucket by the browser backend. The service worker only reads it;
            // installation owns every write and never revalidates an image.
            urlPattern: ({ sameOrigin, url }) =>
              sameOrigin && /^\/__visual-packs\/sha256\/[0-9a-f]{64}\.(jpg|png|webp|svg)$/.test(url.pathname),
            handler: "CacheOnly",
            options: {
              cacheName: "phase-visual-pack-scryfall-images-v1",
            },
          },
          {
            // Same-origin static imagery from public/ (battlefield art, nav
            // icons, logos). Not in the precache manifest — the default glob
            // only covers js/css/html — and unhashed, so StaleWhileRevalidate
            // keeps them offline-available without pinning stale copies past
            // a deploy.
            urlPattern: ({ sameOrigin, request }) =>
              sameOrigin && request.destination === "image",
            handler: "StaleWhileRevalidate",
            options: {
              cacheName: "static-images",
              expiration: { maxEntries: 300, purgeOnQuotaError: true },
            },
          },
        ],
      },
    }),
    compression({ algorithms: ["brotliCompress"] }),
  ],
  define,
  worker: {
    plugins: () => [wasmEnvShim(), externalEngineWasm()],
  },
  // Vite's host-check rejects requests with a Host header outside its
  // known list — required to allow the Caddy proxy at local.phase-rs.dev
  // (see Caddyfile). HMR's injected websocket client connects back to the
  // page origin, so it needs `clientPort: 443` and `protocol: wss` to
  // hit Caddy rather than the bare :5173 dev server. Both are gated on a
  // hostname presence check so plain `pnpm dev` on localhost still works.
  server: {
    // Every consumer of this dev server pins :5173 as a literal it cannot
    // re-resolve — tauri.conf.json's `devUrl`, the Caddyfile's reverse_proxy
    // upstreams, the Tiltfile's link. `strictPort` is the enforcement: vite
    // defaults it to false and on EADDRINUSE drifts to ++port, announced only
    // by an info line that scrolls past inside `tauri dev`, leaving the shell
    // on a dead URL painting a blank white document. `port` declares the pin;
    // `strictPort` is what holds it. `vite preview` inherits strictPort from
    // here (its own port stays 4173), so `pnpm preview` refuses.
    port: 5173,
    strictPort: true,
    allowedHosts: ["local.phase-rs.dev", ".local.phase-rs.dev"],
    hmr: process.env.CADDY_PROXY === "1"
      ? { protocol: "wss", host: "local.phase-rs.dev", clientPort: 443 }
      : undefined,
    // Forward deck-import-service calls to a locally-running `wrangler dev` so
    // the browser sees a same-origin response (no CORS) and the client can use
    // a relative URL identical to its production same-origin proxy path. The
    // production build sets VITE_IMPORT_DECK_URL to the absolute lobby host.
    proxy: {
      "/import-deck": {
        target: process.env.VITE_IMPORT_DECK_PROXY ?? "http://localhost:8787",
        changeOrigin: true,
      },
    },
  },
  build: {
    target: "esnext",
    rollupOptions: { output: uiStyleOutput },
  },
  };
});
