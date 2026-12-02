import { useEffect, useId, useRef, useState } from "react";
import type { TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { useNavigate } from "react-router";

import { onEngineLost, onEngineSlow } from "../../game/engineRecovery";
import type { DownloadResult } from "../../services/fileDownload";
import { exportGameStateDebugZip } from "../../services/gameStateExport";
import { useGameStore } from "../../stores/gameStore";
import type { GameState } from "../../adapter/types";
import { copyText } from "../../services/copyText";
import { FocusScope } from "../ui/FocusScope";

/**
 * Layer 3 fallback for engine state loss — the user-facing prompt.
 *
 * Two presentations driven by whether the Rust panic hook captured a message:
 *
 * - **Engine crashed (panic captured):** the engine's thread-local state was
 *   lost because Rust code panicked. Re-running the same input would re-panic,
 *   so we don't retry — instead we surface the panic text and a one-click
 *   "Report on GitHub" link with diagnostic context pre-filled. Reload still
 *   works because `GameProvider` resumes from IDB on mount, but the panic
 *   itself needs an engine fix.
 *
 * - **Connection lost (no panic):** the legacy transient-loss path —
 *   worker restart, PWA update activation race. Reload restores from IDB.
 *
 * - **Engine request slow:** the worker has not replied within the watchdog
 *   window, but the request is still in flight. The player may keep waiting
 *   without reloading; a late worker response completes the original action.
 *
 * The listener is de-duped (`shown` latch) so repeated failures within
 * the same tab session don't stack multiple modals.
 */
/**
 * Frozen-at-trigger snapshot used for diagnostics. Captured inside the
 * onEngineLost listener — NOT read from the store at render time, because
 * the recovery path may have nulled gameId/gameMode before the user clicks
 * "Copy diagnostic" or "Report on GitHub".
 */
interface EngineLostSnapshot {
  kind: "lost" | "slow";
  reason: string;
  panic: string | null;
  gameId: string | null;
  gameMode: string | null;
  gameState: GameState | null;
}

export function EngineLostModal() {
  const { t } = useTranslation(["game", "common"]);
  const navigate = useNavigate();
  const titleId = useId();
  const overlayRef = useRef<HTMLDivElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const initialFocusRef = useRef<HTMLButtonElement>(null);
  const [snapshot, setSnapshot] = useState<EngineLostSnapshot | null>(null);
  const [showDetails, setShowDetails] = useState(false);
  const [copied, setCopied] = useState(false);
  const [exportOutcome, setExportOutcome] = useState<DownloadResult["kind"] | null>(null);
  // One export at a time: two in flight would resolve in either order.
  const [isExporting, setIsExporting] = useState(false);
  // A later click lands inside the previous one's clear window, so each label
  // timer has to be cancelled rather than left to wipe the newer result.
  const copyResetRef = useRef<number | null>(null);
  const exportResetRef = useRef<number | null>(null);
  // Invariant: nothing after an await touches state once unmounted.
  const mountedRef = useRef(false);

  useEffect(() => {
    // External latch instead of a setState updater with a side effect.
    // Updater functions can run multiple times in React concurrent mode,
    // which would double-set state and could double-show the modal
    // after a state reset in dev (StrictMode).
    let fired = false;
    const snapshotStore = (kind: EngineLostSnapshot["kind"], event: { reason: string; panic?: string }) => {
      // Snapshot store fields right now — recovery / cleanup paths may
      // null these before the user interacts with the modal, which would
      // leave the diagnostic blank exactly when it matters most.
      const { gameId, gameMode, gameState } = useGameStore.getState();
      setSnapshot({
        kind,
        reason: event.reason,
        panic: event.panic ?? null,
        gameId,
        gameMode,
        gameState,
      });
    };
    const unsubscribeLost = onEngineLost((event) => {
      if (fired) return;
      fired = true;
      snapshotStore("lost", event);
    });
    const unsubscribeSlow = onEngineSlow((event) => {
      if (fired) return;
      snapshotStore("slow", event);
    });
    return () => {
      unsubscribeLost();
      unsubscribeSlow();
    };
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (copyResetRef.current !== null) window.clearTimeout(copyResetRef.current);
      if (exportResetRef.current !== null) window.clearTimeout(exportResetRef.current);
    };
  }, []);

  if (!snapshot) return null;

  const { reason, panic } = snapshot;
  const handleReload = () => {
    window.location.reload();
  };
  const handleContinueWaiting = () => {
    setSnapshot(null);
  };
  const handleMainMenu = () => {
    setSnapshot(null);
    navigate("/");
  };

  const isPanic = panic !== null;
  const isSlowRequest = snapshot.kind === "slow";
  // Legacy timeout events may still arrive through the terminal path (for
  // example, from an older adapter implementation). Show timeout-specific copy
  // instead of the connection text when there is no panic payload.
  const isTimeout = isSlowRequest || (!isPanic && reason.endsWith("-timeout"));
  const diagnostic = buildDiagnostic(snapshot);

  const handleCopy = async () => {
    if (!(await copyText(diagnostic))) {
      // Fall back to a prompt so the user can copy manually rather than being
      // left stuck — the whole point of this modal is making the report easy.
      window.prompt(t("engineLost.copyPrompt"), diagnostic);
      return;
    }
    if (!mountedRef.current) return;
    setCopied(true);
    if (copyResetRef.current !== null) window.clearTimeout(copyResetRef.current);
    copyResetRef.current = window.setTimeout(() => setCopied(false), 2000);
  };

  const handleExport = async () => {
    if (!snapshot.gameState) return;
    // "requested" keeps its own label: this is the recovery path, so a snapshot
    // nothing has confirmed must not read as one the player can go find.
    const show = (kind: DownloadResult["kind"]) => {
      // The reachable case: under the shell the export waits up to ten seconds,
      // so this can arm a timer past the cleanup that would have cleared it.
      if (!mountedRef.current) return;
      setExportOutcome(kind);
      if (exportResetRef.current !== null) window.clearTimeout(exportResetRef.current);
      exportResetRef.current = window.setTimeout(() => setExportOutcome(null), 2000);
    };
    setIsExporting(true);
    setExportOutcome(null);
    try {
      const result = await exportGameStateDebugZip(snapshot.gameState);
      show(result.kind);
    } catch (err) {
      if (err instanceof DOMException && err.name === "AbortError") return;
      show("failed");
    } finally {
      if (mountedRef.current) setIsExporting(false);
    }
  };

  const reportUrl = buildReportUrl({ panic, diagnostic }, t);

  return (
    // Keyed by kind so a slow prompt that turns into a lost one re-runs
    // initial focus (Continue waiting is gone; Reload takes focus).
    <FocusScope
      key={snapshot.kind}
      active
      containerRef={dialogRef}
      ownerRef={overlayRef}
      initialFocusRef={initialFocusRef}
      // Escape dismisses only the slow-request prompt. A lost engine has no
      // dismissal: the player must reload or leave, so Escape does nothing.
      onEscape={isSlowRequest ? handleContinueWaiting : () => {}}
    >
      {({ onKeyDown }) => (
        <div
          ref={overlayRef}
          className="fixed inset-0 z-[100] flex items-center justify-center"
          data-engine-lost-reason={reason}
          onKeyDown={onKeyDown}
        >
          {/* The backdrop has no action. Keep a press on it from moving focus
              out of the dialog to the page, where Enter and Space would reach
              the game's shortcuts. */}
          <div
            className="absolute inset-0 bg-black/80"
            onMouseDown={(event) => event.preventDefault()}
          />
          <div
            ref={dialogRef}
            className="relative z-10 max-w-lg rounded-xl bg-gray-900 p-8 shadow-2xl ring-1 ring-rose-700/60"
            role="dialog"
            aria-modal="true"
            aria-labelledby={titleId}
            tabIndex={-1}
          >
            {isPanic ? (
              <>
                <h2 id={titleId} className="mb-3 text-xl font-bold text-white">
                  {t("engineLost.crashTitle")}
                </h2>
                <p className="mb-4 text-sm text-gray-300">
                  <Trans
                    i18nKey="engineLost.crashBody"
                    t={t}
                    components={{ strong: <strong className="text-rose-200" /> }}
                  />
                </p>
                <pre className="mb-4 max-h-40 overflow-auto rounded-lg bg-black/60 p-3 font-mono text-[11px] leading-relaxed text-rose-100 whitespace-pre-wrap">
                  {panic}
                </pre>
              </>
            ) : isTimeout ? (
              <>
                <h2 id={titleId} className="mb-3 text-xl font-bold text-white">
                  {t("engineLost.timeoutTitle")}
                </h2>
                <p className="mb-4 text-sm text-gray-300">
                  {t("engineLost.timeoutBody")}
                </p>
              </>
            ) : (
              <>
                <h2 id={titleId} className="mb-3 text-xl font-bold text-white">
                  {t("engineLost.connectionTitle")}
                </h2>
                <p className="mb-4 text-sm text-gray-300">
                  {t("engineLost.connectionBody")}
                </p>
              </>
            )}
            {showDetails ? (
              <p className="mb-6 font-mono text-[11px] text-gray-500">
                {t("engineLost.diagnostic", { reason })}
              </p>
            ) : (
              <button
                type="button"
                onClick={() => setShowDetails(true)}
                className="mb-6 text-[11px] text-gray-600 underline hover:text-gray-400"
              >
                {t("engineLost.showDetails")}
              </button>
            )}
            <div className="flex flex-wrap justify-end gap-3">
              <button
                type="button"
                onClick={handleExport}
                disabled={isExporting || !snapshot.gameState}
                className="rounded-lg bg-gray-700 px-4 py-2 text-sm font-semibold text-white transition-colors hover:bg-gray-600 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {exportOutcome === "failed"
                  ? t("engineLost.exportFailed")
                  : exportOutcome === "requested"
                    ? t("engineLost.exportRequested")
                    : exportOutcome === "saved"
                      ? t("engineLost.exported")
                      : t("engineLost.exportClientSnapshot")}
              </button>
              {isPanic && (
                <>
                  <button
                    type="button"
                    onClick={handleCopy}
                    className="rounded-lg bg-gray-700 px-4 py-2 text-sm font-semibold text-white transition-colors hover:bg-gray-600"
                  >
                    {copied ? t("engineLost.copied") : t("engineLost.copyDiagnostic")}
                  </button>
                  <a
                    href={reportUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="rounded-lg bg-amber-600 px-4 py-2 text-sm font-semibold text-white transition-colors hover:bg-amber-500"
                  >
                    {t("engineLost.reportOnGithub")}
                  </a>
                </>
              )}
              {isSlowRequest && (
                <button
                  type="button"
                  onClick={handleContinueWaiting}
                  ref={initialFocusRef}
                  className="rounded-lg bg-cyan-700 px-4 py-2 text-sm font-semibold text-white transition-colors hover:bg-cyan-600"
                >
                  {t("engineLost.continueWaiting")}
                </button>
              )}
              {!isSlowRequest && (
                <button
                  type="button"
                  onClick={handleMainMenu}
                  className="rounded-lg bg-gray-700 px-4 py-2 text-sm font-semibold text-white transition-colors hover:bg-gray-600"
                >
                  {t("common:gameMenu.mainMenu")}
                </button>
              )}
              <button
                ref={isSlowRequest ? undefined : initialFocusRef}
                onClick={handleReload}
                className="rounded-lg bg-rose-600 px-4 py-2 text-sm font-semibold text-white transition-colors hover:bg-rose-500"
              >
                {t("engineLost.reload")}
              </button>
            </div>
          </div>
        </div>
      )}
    </FocusScope>
  );
}

/**
 * Build the diagnostic blob that ships with both the clipboard copy and the
 * GitHub issue body. Kept compact (no full state dump) so it round-trips
 * through `mailto:` / GitHub URL length limits without truncation, and so a
 * triager can read it without scrolling.
 *
 * All inputs come from the listener-time snapshot — never re-read from the
 * store, because recovery may have nulled gameId/gameMode by the time the
 * user opens this report.
 */
function buildDiagnostic({ reason, panic, gameId, gameMode }: EngineLostSnapshot): string {
  const lines = [
    `Build: v${__APP_VERSION__} (${__BUILD_HASH__})`,
    `Diagnostic tag: ${reason}`,
    `Game id: ${gameId ?? "<none>"}`,
    `Game mode: ${gameMode ?? "<none>"}`,
    `User agent: ${navigator.userAgent}`,
    "",
    "Panic:",
    panic ?? "<no panic captured>",
  ];
  return lines.join("\n");
}

/**
 * Pre-fill a GitHub issue with the diagnostic. URL-encoded, so users can
 * one-click from the modal and just hit "Submit". Title is short + the
 * panic's source location so duplicates collapse.
 */
/** GitHub caps the issue URL around 8 KB. Truncate the diagnostic so a
 *  pathological panic (deep serde error, multi-line backtrace) doesn't bust
 *  the limit and silently drop fields. The clipboard copy keeps the full
 *  text — only the URL prefill is bounded. */
const MAX_DIAGNOSTIC_CHARS_IN_URL = 4000;

function buildReportUrl(
  {
    panic,
    diagnostic,
  }: {
    panic: string | null;
    diagnostic: string;
  },
  t: TFunction<"game">,
): string {
  const titleSeed = panic
    ? extractPanicSummary(panic)
    : t("engineLost.reportConnectionSummary");
  const title = t("engineLost.reportTitle", { summary: titleSeed });
  const truncated =
    diagnostic.length > MAX_DIAGNOSTIC_CHARS_IN_URL
      ? `${diagnostic.slice(0, MAX_DIAGNOSTIC_CHARS_IN_URL)}\n[…truncated; click "Copy diagnostic" for full text]`
      : diagnostic;
  const body = t("engineLost.reportWhatHappened", { diagnostic: truncated });
  const params = new URLSearchParams({
    title,
    body,
    labels: "bug,engine-crash",
  });
  return `${__GIT_REPO_URL__}/issues/new?${params.toString()}`;
}

/** Extract a short summary from a `panicked at file:line:col: message` line —
 *  used as the issue-title hint. */
function extractPanicSummary(panic: string): string {
  const colonIdx = panic.indexOf(": ");
  if (colonIdx < 0) return panic.slice(0, 80);
  const summary = panic.slice(colonIdx + 2).split("\n")[0];
  return summary.length > 80 ? `${summary.slice(0, 77)}…` : summary;
}
