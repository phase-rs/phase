import { CardFoilClockProvider } from "./components/animation/cardVfx/CardFoilOverlay.tsx";
import { lazy, StrictMode, Suspense, useCallback, useEffect, useState, type ReactNode } from "react";
import { BrowserRouter, Routes, Route, Outlet, useSearchParams } from "react-router";

import { AppShell } from "./components/chrome/AppShell";
import { AppToast } from "./components/chrome/AppToast";
import { NativeEngineProgressOverlay } from "./components/chrome/NativeEngineProgressOverlay";
import { RouteTelemetry } from "./components/chrome/RouteTelemetry";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { HostControlTile } from "./components/chrome/HostControlTile";
import { EngineLostModal } from "./components/modal/EngineLostModal";
import { NonFatalPanicToast } from "./components/modal/NonFatalPanicToast";
import { StuckDecisionToast } from "./components/modal/StuckDecisionToast";
import { SplashScreen } from "./components/splash/SplashScreen";
import { useFeedInitialization } from "./hooks/useFeedInitialization";
import { useDesktopDeepLinks } from "./hooks/useDesktopDeepLinks";
import { useHostingSession } from "./hooks/useHostingSession";
import { canonicalizeSavedDeckNames, migrateSavedDecks } from "./services/deckMigrations";
import { useDeckLibraryAutoSync } from "./services/visualPacks/deckLibraryAutoSync";
import { ensurePreload, subscribePreload } from "./startup/preloadAssets";
import { useCardDataStore } from "./stores/cardDataStore";
import { useCloudSyncStore } from "./stores/cloudSyncStore";
import { useEffectiveOffline } from "./stores/connectivityStore";
import { MenuPage } from "./pages/MenuPage";

const GamePage = lazy(() =>
  import("./pages/GamePage").then((m) => ({ default: m.GamePage })),
);
const GameSetupPage = lazy(() =>
  import("./pages/GameSetupPage").then((m) => ({ default: m.GameSetupPage })),
);
const JumpstartPage = lazy(() =>
  import("./pages/JumpstartPage").then((m) => ({ default: m.JumpstartPage })),
);
const CampaignListPage = lazy(() => import("./pages/CampaignListPage").then((m) => ({ default: m.CampaignListPage })));
const CampaignDetailPage = lazy(() => import("./pages/CampaignDetailPage").then((m) => ({ default: m.CampaignDetailPage })));
const CampaignCollectionPage = lazy(() => import("./pages/CampaignCollectionPage").then((m) => ({ default: m.CampaignCollectionPage })));
const CampaignShopPage = lazy(() => import("./pages/CampaignShopPage").then((m) => ({ default: m.CampaignShopPage })));
const CampaignRecyclePage = lazy(() => import("./pages/CampaignRecyclePage").then((m) => ({ default: m.CampaignRecyclePage })));
const CampaignQuickMatchPage = lazy(() => import("./pages/CampaignQuickMatchPage").then((m) => ({ default: m.CampaignQuickMatchPage })));
const CampaignMissionsPage = lazy(() => import("./pages/CampaignMissionsPage").then((m) => ({ default: m.CampaignMissionsPage })));
const CampaignTrainingPage = lazy(() => import("./pages/CampaignTrainingPage").then((m) => ({ default: m.CampaignTrainingPage })));
const CampaignStatsPage = lazy(() => import("./pages/CampaignStatsPage").then((m) => ({ default: m.CampaignStatsPage })));
const CampaignTournamentPage = lazy(() => import("./pages/CampaignTournamentPage").then((m) => ({ default: m.CampaignTournamentPage })));
const CampaignDeckPage = lazy(() => import("./pages/CampaignDeckPage").then((m) => ({ default: m.CampaignDeckPage })));
const MultiplayerPage = lazy(() => import("./pages/MultiplayerPage").then((m) => ({ default: m.MultiplayerPage })));
const DeckBuilderPage = lazy(() => import("./pages/DeckBuilderPage").then((m) => ({ default: m.DeckBuilderPage })));
const MyDecksPage = lazy(() => import("./pages/MyDecksPage").then((m) => ({ default: m.MyDecksPage })));
const CoveragePage = lazy(() => import("./pages/CoveragePage").then((m) => ({ default: m.CoveragePage })));
const DraftLandingPage = lazy(() => import("./pages/DraftLandingPage").then((m) => ({ default: m.DraftLandingPage })));
const DraftPage = lazy(() => import("./pages/DraftPage").then((m) => ({ default: m.DraftPage })));
const DraftPodPage = lazy(() => import("./pages/DraftPodPage").then((m) => ({ default: m.DraftPodPage })));
const DraftSpectatorPage = lazy(() =>
  import("./pages/DraftSpectatorPage").then((m) => ({ default: m.DraftSpectatorPage })),
);
const ReplayPage = lazy(() => import("./pages/ReplayPage").then((m) => ({ default: m.ReplayPage })));
const OpenDesktopPage = lazy(() => import("./pages/OpenDesktopPage").then((m) => ({ default: m.OpenDesktopPage })));
const TournamentLandingPage = lazy(() => import("./pages/TournamentLandingPage").then((m) => ({ default: m.TournamentLandingPage })));
const TournamentPage = lazy(() => import("./pages/TournamentPage").then((m) => ({ default: m.TournamentPage })));

function DevStrict({ children }: { children: ReactNode }) {
  if (!import.meta.env.DEV) return children;
  return <StrictMode>{children}</StrictMode>;
}

function GamePresentationLayout() {
  return <CardFoilClockProvider><Outlet /></CardFoilClockProvider>;
}

function GameRouteElement() {
  const [searchParams] = useSearchParams();
  const mode = searchParams.get("mode");
  const isP2PGame = mode === "p2p-host" || mode === "p2p-join";

  if (isP2PGame) return <GamePage />;
  return (
    <DevStrict>
      <GamePage />
    </DevStrict>
  );
}

export function App() {
  return (
    <BrowserRouter useTransitions={false}>
      <AppContent />
    </BrowserRouter>
  );
}

function AppContent() {
  const effectiveOffline = useEffectiveOffline();
  const feedInitializationReady = useFeedInitialization(effectiveOffline);
  useHostingSession();
  useDesktopDeepLinks();

  // One-shot localStorage migrations. Must run before cloud-sync init so the
  // first sync sees the canonical (repaired) deck shapes and doesn't push a
  // tab full of "changed" decks that are byte-identical after repair.
  useEffect(() => {
    migrateSavedDecks();
  }, []);

  const cardDataStatus = useCardDataStore((s) => s.status);
  useEffect(() => {
    if (cardDataStatus !== "ready") return;
    void canonicalizeSavedDeckNames().catch(() => {/* best-effort; saved names still resolve */});
  }, [cardDataStatus]);

  // Connectivity policy is the sole lifecycle authority. Offline mode keeps
  // local dirty observation alive through pause(); only online generations own
  // a cleanup function.
  useEffect(() => {
    if (effectiveOffline) {
      useCloudSyncStore.getState().pause();
      return;
    }
    return useCloudSyncStore.getState().init();
  }, [effectiveOffline]);

  useDeckLibraryAutoSync(effectiveOffline, feedInitializationReady);

  const [showSplash, setShowSplash] = useState(true);
  const [progress, setProgress] = useState(0);
  const [loadLabel, setLoadLabel] = useState("Loading...");

  // Run startup preload for shell-safe assets only.
  useEffect(() => {
    if (!showSplash) return;

    const unsub = subscribePreload((p) => {
      setProgress(p.percent);
      if (p.phase === "audio") setLoadLabel("Loading audio...");
      else setLoadLabel("Ready");
    });
    ensurePreload();
    return unsub;
  }, [showSplash]);

  const handleSplashComplete = useCallback(() => {
    setShowSplash(false);
  }, []);

  return (
    <div className="min-h-screen bg-gray-950 text-white">
      <RouteTelemetry />
      {showSplash && (
        <SplashScreen progress={progress} onComplete={handleSplashComplete} label={loadLabel} />
      )}
      <ErrorBoundary>
      <Suspense fallback={<div className="flex min-h-screen items-center justify-center"><div className="h-8 w-8 animate-spin rounded-full border-2 border-gray-500 border-t-white" /></div>}>
        <Routes>
          {/* Modern app shell (rail + tab bar + single scene) wraps every
              out-of-match surface; /game/:id stays full-screen outside it. */}
          <Route element={<AppShell />}>
            <Route path="/" element={<DevStrict><MenuPage /></DevStrict>} />
            <Route path="/setup" element={<DevStrict><GameSetupPage /></DevStrict>} />
            <Route path="/jumpstart" element={<DevStrict><JumpstartPage /></DevStrict>} />
            <Route path="/campaign" element={<DevStrict><CampaignListPage /></DevStrict>} />
            <Route path="/campaign/:id" element={<DevStrict><CampaignDetailPage /></DevStrict>} />
            <Route path="/campaign/:id/collection" element={<DevStrict><CampaignCollectionPage /></DevStrict>} />
            <Route path="/campaign/:id/shop" element={<DevStrict><CampaignShopPage /></DevStrict>} />
            <Route path="/campaign/:id/quick" element={<DevStrict><CampaignQuickMatchPage /></DevStrict>} />
            <Route path="/campaign/:id/tournament" element={<DevStrict><CampaignTournamentPage /></DevStrict>} />
            <Route path="/campaign/:id/missions" element={<DevStrict><CampaignMissionsPage /></DevStrict>} />
            <Route path="/campaign/:id/training" element={<DevStrict><CampaignTrainingPage /></DevStrict>} />
            <Route path="/campaign/:id/stats" element={<DevStrict><CampaignStatsPage /></DevStrict>} />
            <Route path="/campaign/:id/recycle" element={<DevStrict><CampaignRecyclePage /></DevStrict>} />
            <Route path="/campaign/:id/decks/:deckId" element={<DevStrict><CampaignDeckPage /></DevStrict>} />
            <Route path="/multiplayer" element={<DevStrict><MultiplayerPage /></DevStrict>} />
            <Route path="/my-decks" element={<DevStrict><MyDecksPage /></DevStrict>} />
            <Route path="/deck-builder" element={<DevStrict><DeckBuilderPage /></DevStrict>} />
            <Route path="/coverage" element={<DevStrict><CoveragePage /></DevStrict>} />
            <Route path="/draft" element={<DevStrict><DraftLandingPage /></DevStrict>} />
            <Route path="/draft/quick" element={<DevStrict><DraftPage /></DevStrict>} />
            <Route path="/tournament" element={<DevStrict><TournamentLandingPage /></DevStrict>} />
            <Route path="/tournament/:code" element={<DevStrict><TournamentPage /></DevStrict>} />
            <Route path="/draft-pod" element={<DraftPodPage />} />
            <Route path="/draft-spectator" element={<DraftSpectatorPage />} />
          </Route>
          <Route element={<GamePresentationLayout />}>
            <Route path="/game/:id" element={<GameRouteElement />} />
            <Route path="/replay" element={<ReplayPage />} />
          </Route>
          <Route path="/open-desktop" element={<OpenDesktopPage />} />
        </Routes>
      </Suspense>
      </ErrorBoundary>
      <HostControlTile />
      <AppToast />
      <NativeEngineProgressOverlay />
      <EngineLostModal />
      <NonFatalPanicToast />
      <StuckDecisionToast />
    </div>
  );
}
