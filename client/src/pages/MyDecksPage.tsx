import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { MenuParticles } from "../components/menu/MenuParticles";
import { MenuShell } from "../components/menu/MenuShell";
import { MyDecks } from "../components/menu/MyDecks";
import { launchImportedDeck, prepareImportedDeckLaunch, type ImportedDeckLaunch } from "../services/deckImport";
import { parseDeckImportLink, type DeckImportLink } from "../services/deckImportLink";
import { captureParsedLaunchDeck } from "../services/deckSubmission";
import { useCardDataStore } from "../stores/cardDataStore";

export function MyDecksPage() {
  const navigate = useNavigate();
  const location = useLocation();
  const { t } = useTranslation("menu");
  useAudioContext("deck_builder");
  // An import deep link is read once, at mount; the effect below then clears it from the URL.
  const [link] = useState(() => parseDeckImportLink(location.hash.slice(1)));
  const [linkDialog, setLinkDialog] = useState<{ link: DeckImportLink; error: string | null } | null>(
    () => (link && link.launch?.confirmation !== "Immediate" ? { link, error: null } : null),
  );
  const playImportedDeck = useCallback(
    (launch: ImportedDeckLaunch) => launchImportedDeck(navigate, launch),
    [navigate],
  );

  useEffect(() => {
    if (location.hash) navigate({ pathname: location.pathname, search: location.search }, { replace: true });
  }, [location.hash, location.pathname, location.search, navigate]);

  // `start=now`: launch without saving. A list with no cards, or a failed preparation, falls
  // back to the prefilled dialog with its error.
  useEffect(() => {
    const launch = link?.launch;
    if (!link || launch?.confirmation !== "Immediate") return;
    let cancelled = false;
    prepareImportedDeckLaunch(link.text, launch.format).then(
      (prepared) => {
        if (cancelled) return;
        if (prepared.type === "NoCards") {
          setLinkDialog({ link, error: t("importDeck.errorNoCards") });
          return;
        }
        launchImportedDeck(navigate, {
          deck: captureParsedLaunchDeck(prepared.deck),
          format: prepared.format,
          difficulty: launch.difficulty,
          opponent: launch.opponent,
        });
      },
      () => {
        if (cancelled) return;
        setLinkDialog({ link, error: t("importDeck.errorGeneric") });
      },
    );
    // StrictMode runs this effect twice; the discarded first run must not launch.
    return () => {
      cancelled = true;
    };
  }, [link, navigate, t]);

  // Warm the shared card DB so deck compat/coverage scans below are instant.
  // Idempotent; closes the deep-link hole when opening /my-decks directly.
  useEffect(() => {
    void useCardDataStore.getState().warm();
  }, []);

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <MenuParticles />
      <ScreenChrome onBack={() => navigate("/")} />
      <div className="menu-scene__vignette" />
      <div className="menu-scene__sigil menu-scene__sigil--left" />
      <div className="menu-scene__sigil menu-scene__sigil--right" />
      <div className="menu-scene__haze" />

      <MenuShell
        eyebrow={t("myDecksPage.eyebrow")}
        title={t("myDecksPage.title")}
        description={t("myDecksPage.description")}
        layout="stacked"
      >
        <MyDecks
          mode="manage"
          onCreateDeck={() => navigate("/deck-builder?create=1&returnTo=%2Fmy-decks")}
          onEditDeck={(name) =>
            navigate(`/deck-builder?deck=${encodeURIComponent(name)}&returnTo=%2Fmy-decks`)
          }
          importLink={linkDialog && {
            text: linkDialog.link.text,
            error: linkDialog.error,
            launchRequest: linkDialog.link.launch && { launch: linkDialog.link.launch, onPlay: playImportedDeck },
          }}
          onImportLinkClose={() => setLinkDialog(null)}
        />
      </MenuShell>
    </div>
  );
}
