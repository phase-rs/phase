import "./polyfills/cryptoRandomUUID";
import { createRoot } from "react-dom/client";
// Self-hosted variable webfonts (served from node_modules by Vite — no Google
// CDN). Newsreader = serif display; JetBrains Mono = codes / tabular numbers.
import "@fontsource-variable/newsreader";
import "@fontsource-variable/jetbrains-mono";
// Mana/loyalty/counter iconography (Andrew Gioia's mana-font). The vendored
// mana.css ships legacy eot/woff/ttf/svg faces for "Mana" plus an unused
// "MPlantin" serif; the `trimManaFont` Vite plugin rewrites this import at build
// time to a single woff2-only "Mana" @font-face (see vite.config.ts) so only one
// 187 KB font is bundled here and in the Tauri app.
import "mana-font/css/mana.css";
import "./index.css";
import "./i18n"; // initialize i18next before any component renders
import { App } from "./App";
import { installHiddenDocumentMotion } from "./animation/hiddenDocumentMotion";
import { registerServiceWorker } from "./pwa/registerServiceWorker";
import { deleteRetiredCaches } from "./pwa/retiredCaches";
import { registerTauriUpdater } from "./pwa/tauriUpdater";
import { installChunkReloadHandler } from "./pwa/chunkReloadHandler";
import { installTauriExternalLinkHandler } from "./services/externalLinks";
import { importLegacyStorage, markRemoteLoadOk } from "./services/legacyMigration";
import { installTelemetry } from "./services/telemetryEvents";
import { initializeHostPlatform } from "./services/platform";
import { initializeConnectivity } from "./stores/connectivityStore";
import { installUiStyle } from "./uiStyle/applyUiStyle";

export async function bootstrap(): Promise<void> {
  // Before anything renders: a tab opened in the background must not start
  // CSS animations it can never finish (see animation/hiddenDocumentMotion).
  installHiddenDocumentMotion();

  await initializeHostPlatform();

  // Cloud-sync restores its Supabase session from an App effect, so migration
  // must finish before React mounts and that effect can observe localStorage.
  await importLegacyStorage();

  // Connectivity persistence intentionally hydrates after legacy migration and
  // before any React effect or background registration can own a network path.
  await initializeConnectivity();

  // Before the first paint, so a chosen interface style never flashes the default
  // look first. Resolves at once for the default, which loads nothing, and gives
  // up waiting on a slow style, which then arrives after the app has rendered.
  await installUiStyle();

  // StrictMode is scoped inside App.tsx instead of wrapping the root. P2P game
  // sessions own PeerJS resources whose cleanup is intentionally destructive, so
  // those routes opt out of dev-only StrictMode double-mounting.
  createRoot(document.getElementById("root")!).render(<App />);

  registerServiceWorker();
  void deleteRetiredCaches();
  registerTauriUpdater();
  installChunkReloadHandler();
  installTauriExternalLinkHandler();
  installTelemetry();

  // Wait for the initial app-shell render before unlocking offline navigation
  // from the bundled bootstrap page on subsequent launches.
  window.requestAnimationFrame(markRemoteLoadOk);
}

void bootstrap();
