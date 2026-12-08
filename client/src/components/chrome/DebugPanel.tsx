import { strToU8, zipSync } from "fflate";
import type { ChangeEvent } from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { LocalCheckpoint, PersistedGameState } from "../../adapter/types";
import { persistedGameStateView, supportsTurnRewind } from "../../adapter/types";
import { audioManager } from "../../audio/AudioManager";
import { deliverDebugRestoreResult, restoreDebugGameState, restoreGameState } from "../../game/dispatch";
import { usePlayerId } from "../../hooks/usePlayerId";
import { getSeatColor } from "../../hooks/useSeatColor";
import {
  copyGameStateDebugSnapshot,
  exportAuthoritativeGameStateZip,
  exportGameStateDebugZip,
} from "../../services/gameStateExport";
import { gameStateFromImportText, readImportFile } from "../../services/gameStateImport";
import { canExportAuthoritativeState, useGameStore } from "../../stores/gameStore";
import { getPlayerDisplayName } from "../../stores/multiplayerStore";
import { useUiStore } from "../../stores/uiStore";
import { DebugActions } from "./DebugActions";
import { copyText } from "../../services/copyText";

const SCROLL_THRESHOLD = 40; // px from bottom to count as "at bottom"

type ConsoleLevel = "log" | "warn" | "error" | "debug";
const CONSOLE_LEVELS: readonly ConsoleLevel[] = ["error", "warn", "log", "debug"] as const;

interface ConsoleEntry {
  level: ConsoleLevel;
  message: string;
  timestamp: number;
}

/** Ring buffer of captured console output, shared across mount/unmount cycles. */
const consoleLogs: ConsoleEntry[] = [];
const MAX_CONSOLE_ENTRIES = 200;
let consolePatched = false;

function patchConsole(): void {
  if (consolePatched) return;
  consolePatched = true;

  const levels = ["log", "warn", "error", "debug"] as const;
  for (const level of levels) {
    const original = console[level].bind(console);
    console[level] = (...args: unknown[]) => {
      original(...args);
      const message = args.map((a) =>
        typeof a === "string" ? a : JSON.stringify(a, null, 2),
      ).join(" ");
      consoleLogs.push({ level, message, timestamp: Date.now() });
      if (consoleLogs.length > MAX_CONSOLE_ENTRIES) {
        consoleLogs.splice(0, consoleLogs.length - MAX_CONSOLE_ENTRIES);
      }
    };
  }
}

// Patch immediately so we capture logs from app startup
patchConsole();

export function DebugPanel({
  aiDecisionDiagnosticsAvailable = false,
}: {
  aiDecisionDiagnosticsAvailable?: boolean;
}) {
  const { t } = useTranslation(["common", "game"]);
  const open = useUiStore((s) => s.debugPanelOpen);
  const turnCheckpoints = useGameStore((s) => s.turnCheckpoints);
  const rewindTargets = useGameStore((s) => s.rewindTargets);
  const adapter = useGameStore((s) => s.adapter);
  const gameState = useGameStore((s) => s.gameState);
  const gameMode = useGameStore((s) => s.gameMode);
  const canExportAuthoritative = canExportAuthoritativeState(gameMode)
    && adapter?.exportPersistenceState !== undefined;
  // The transport, not the mode, decides whether a rollback request can be
  // bound to an authenticated session — same idiom as `supportsMatchConcede`.
  const rewindAdapter = supportsTurnRewind(adapter) ? adapter : null;
  const localPlayerId = usePlayerId();
  const [importText, setImportText] = useState("");
  const [status, setStatus] = useState<{ type: "success" | "error"; message: string } | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const importFileInputRef = useRef<HTMLInputElement>(null);
  const latestImport = useRef(0);
  useEffect(() => () => { latestImport.current++; }, []);
  const [consoleSnapshot, setConsoleSnapshot] = useState<ConsoleEntry[]>([]);
  const [enabledLevels, setEnabledLevels] = useState<Set<ConsoleLevel>>(
    // `debug` starts off — it's the noisiest level and most viewers want it
    // hidden until they explicitly reach for it.
    () => new Set<ConsoleLevel>(["log", "warn", "error"]),
  );
  const consoleContainerRef = useRef<HTMLDivElement>(null);

  // Smart scroll tracking: only auto-scroll if user is at the bottom
  const isAtBottomRef = useRef(true);
  const [newMessageCount, setNewMessageCount] = useState(0);
  const [showJumpToBottom, setShowJumpToBottom] = useState(false);
  const prevSnapshotLenRef = useRef(0);

  // Tab lives in uiStore so external entry points (Sandbox Tools nudge/button)
  // can open the panel straight to "actions" via `openSandboxTools()`.
  const activeTab = useUiStore((s) => s.debugPanelTab);
  const setActiveTab = useUiStore((s) => s.setDebugPanelTab);
  const aiDecisionCaptureEnabled = useUiStore((s) => s.aiDecisionCaptureEnabled);
  const setAiDecisionCaptureEnabled = useUiStore((s) => s.setAiDecisionCaptureEnabled);
  // Deliberately NOT `!hasRemoteHumans(gameMode)`, despite reading like a
  // company question. This is the set of modes whose adapter implements
  // `restoreState`: `WasmAdapter` does; `WebSocketAdapter.restoreState`
  // throws, as does the P2P adapter. Widening it to `native-ai` would light
  // up a button that throws. Server-authoritative restore for
  // wire-authoritative sessions is a separate piece of work.
  const canRestoreCheckpoints = gameMode === "ai" || gameMode === "local";

  const handleRestore = useCallback(async (state: LocalCheckpoint) => {
    setStatus(null);
    const err = await restoreGameState(state, { preserveCheckpoints: true });
    if (err) {
      setStatus({ type: "error", message: err });
    } else {
      setStatus({ type: "success", message: "State restored" });
    }
  }, []);

  const finishImport = useCallback(async (state: PersistedGameState, intent: number, message: string) => {
    const result = await restoreDebugGameState(state, "external");
    await deliverDebugRestoreResult(result, () => intent === latestImport.current, (current) => {
      if (current.kind === "failed") {
        setStatus({ type: "error", message: current.message });
      } else {
        setStatus({ type: "success", message });
        setImportText("");
      }
    });
  }, []);

  const handleImport = useCallback(async () => {
    const intent = ++latestImport.current;
    setStatus(null);
    const state = gameStateFromImportText(importText);
    if (typeof state === "string") {
      setStatus({ type: "error", message: state });
      return;
    }

    await finishImport(state, intent, "State restored from import");
  }, [finishImport, importText]);

  const handleImportFile = useCallback(async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) return;

    const intent = ++latestImport.current;
    setStatus(null);
    let fileText: string;
    try {
      fileText = await readImportFile(file);
    } catch (err: unknown) {
      if (intent !== latestImport.current) return;
      const message = err instanceof Error ? err.message : "Failed to read file";
      setStatus({ type: "error", message });
      return;
    }

    if (intent !== latestImport.current) return;
    const state = gameStateFromImportText(fileText);
    if (typeof state === "string") {
      setStatus({ type: "error", message: state });
      return;
    }

    await finishImport(state, intent, `State restored from ${file.name}`);
  }, [finishImport]);

  const handleCopyState = useCallback(() => {
    if (!gameState) return;
    copyGameStateDebugSnapshot(gameState)
      .then(() => setStatus({ type: "success", message: "Copied to clipboard" }))
      .catch(() => setStatus({ type: "error", message: "Failed to copy" }));
  }, [gameState]);

  const handleExportGameState = useCallback((kind: "authoritative" | "display") => {
    const exported = kind === "authoritative"
      ? adapter && exportAuthoritativeGameStateZip(adapter)
      : gameState && exportGameStateDebugZip(gameState);
    if (!exported) return;
    exported
      .then((result) => {
        // Under the desktop shell the message waits for the real destination;
        // a browser can only ever name the file it asked for.
        if (result.kind === "failed") {
          return setStatus({ type: "error", message: t("help.status.exportFailed") });
        }
        const message =
          result.kind === "requested"
            ? t("help.status.exportRequested", { filename: result.filename })
            : result.path
              ? t("help.status.exportedTo", { path: result.path })
              : t("help.status.exported", { filename: result.filename });
        setStatus({ type: "success", message });
      })
      .catch((err: unknown) => {
        if (err instanceof DOMException && err.name === "AbortError") return;
        console.error("Game state export failed:", err);
        const detail = err instanceof Error ? err.message : String(err);
        setStatus({ type: "error", message: t("help.status.exportFailedDetail", { detail }) });
      });
  }, [adapter, gameState, t]);

  // Same destination as the top-left report flag. Close this panel first — it
  // renders at z-[9999], above the report dialog's z-50 overlay, so leaving it
  // open would hide the dialog behind it.
  const handleReportCard = useCallback(() => {
    useUiStore.getState().toggleDebugPanel();
    useUiStore.getState().openCardReportDialog();
  }, []);

  // Do not use `scrollIntoView()` here. The panel is rendered inside the
  // paint-contained game board, so that method can also scroll the locked game
  // viewport and leave the battlefield displaced after the panel closes.
  const scrollConsoleToBottom = useCallback(() => {
    const container = consoleContainerRef.current;
    if (!container) return;
    container.scrollTop = container.scrollHeight;
  }, []);

  const scrollToBottom = useCallback(() => {
    scrollConsoleToBottom();
    setNewMessageCount(0);
    setShowJumpToBottom(false);
  }, [scrollConsoleToBottom]);

  const visibleEntries = consoleSnapshot.filter((e) => enabledLevels.has(e.level));

  const toggleLevel = useCallback((level: ConsoleLevel) => {
    setEnabledLevels((prev) => {
      const next = new Set(prev);
      if (next.has(level)) next.delete(level);
      else next.add(level);
      return next;
    });
  }, []);

  const formatEntries = useCallback((entries: ConsoleEntry[]) =>
    entries
      .map((e) => {
        const ts = new Date(e.timestamp).toISOString().slice(11, 23);
        return `${ts} [${e.level}] ${e.message}`;
      })
      .join("\n"),
  []);

  const handleCopyConsole = useCallback(() => {
    if (visibleEntries.length === 0) {
      setStatus({ type: "error", message: "No console entries to copy" });
      return;
    }
    void copyText(formatEntries(visibleEntries)).then((copied) =>
      setStatus(copied
        ? { type: "success", message: `Copied ${visibleEntries.length} entries` }
        : { type: "error", message: "Failed to copy console" }));
  }, [visibleEntries, formatEntries]);

  const handleExportZip = useCallback(() => {
    if (visibleEntries.length === 0) {
      setStatus({ type: "error", message: "No console entries to export" });
      return;
    }
    try {
      const stamp = new Date().toISOString().replace(/[:.]/g, "-");
      const filename = `debug-log-${stamp}.log`;
      const zipped = zipSync(
        { [filename]: strToU8(formatEntries(visibleEntries)) },
        { level: 9 },
      );
      const blob = new Blob([zipped as BlobPart], { type: "application/zip" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `debug-log-${stamp}.zip`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(url);
      setStatus({ type: "success", message: `Exported ${visibleEntries.length} entries` });
    } catch {
      setStatus({ type: "error", message: "Failed to export zip" });
    }
  }, [visibleEntries, formatEntries]);

  const handleConsoleScroll = useCallback(() => {
    const el = consoleContainerRef.current;
    if (!el) return;
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < SCROLL_THRESHOLD;
    isAtBottomRef.current = atBottom;
    if (atBottom) {
      setNewMessageCount(0);
      setShowJumpToBottom(false);
    } else {
      setShowJumpToBottom(true);
    }
  }, []);

  // Refresh console snapshot periodically while the panel is open
  useEffect(() => {
    if (!open) return;
    setConsoleSnapshot([...consoleLogs]);
    const interval = setInterval(() => {
      setConsoleSnapshot([...consoleLogs]);
    }, 1000);
    return () => clearInterval(interval);
  }, [open]);

  // Smart scroll: auto-scroll only when at bottom, track new messages
  // otherwise. Track against the filtered view length so toggling a level
  // off doesn't spuriously count filtered-out arrivals as "new".
  useEffect(() => {
    const newLen = visibleEntries.length;
    const added = newLen - prevSnapshotLenRef.current;
    prevSnapshotLenRef.current = newLen;

    if (added <= 0) return;

    if (isAtBottomRef.current) {
      scrollConsoleToBottom();
    } else {
      setNewMessageCount((prev) => prev + added);
    }
  }, [scrollConsoleToBottom, visibleEntries]);

  if (!open) return null;

  return (
    <div className="fixed right-0 top-0 z-[9999] flex h-full w-80 flex-col border-l border-gray-700 bg-gray-900/95 text-sm text-gray-300 shadow-xl backdrop-blur-sm">
      <div className="flex items-center justify-between border-b border-gray-700 px-3 py-2">
        <span className="font-mono text-xs font-bold uppercase tracking-wider text-gray-400">
          {t("game:sandboxTools.panelTitle")}
        </span>
        <button
          onClick={() => useUiStore.getState().toggleDebugPanel()}
          className="text-gray-500 hover:text-gray-300"
        >
          &times;
        </button>
      </div>

      <div className="flex border-b border-gray-700">
        {(["console", "actions"] as const).map((tab) => (
          <button
            key={tab}
            onClick={() => setActiveTab(tab)}
            className={
              "flex-1 py-1.5 font-mono text-xs uppercase tracking-wider transition-colors " +
              (activeTab === tab
                ? "border-b-2 border-blue-500 text-blue-400"
                : "text-gray-500 hover:text-gray-300")
            }
          >
            {t(`game:sandboxTools.${tab}`)}
          </button>
        ))}
      </div>

      {/* Report a card — always visible regardless of tab; mirrors the
          top-left report flag so players can flag a mis-rendered/misbehaving
          card from here too. */}
      <section className="border-b border-gray-700 px-3 py-2">
        <p className="mb-1 text-xs text-gray-500">
          {t("help.reportCardNudge.debugPrompt")}
        </p>
        <button
          onClick={handleReportCard}
          disabled={!gameState}
          className="flex w-full items-center justify-center gap-1.5 rounded bg-red-600/90 px-2 py-1 text-xs font-medium text-white transition-colors hover:bg-red-500 disabled:cursor-not-allowed disabled:opacity-40"
        >
          <svg
            xmlns="http://www.w3.org/2000/svg"
            viewBox="0 0 20 20"
            fill="none"
            stroke="currentColor"
            strokeWidth={1.5}
            strokeLinecap="round"
            strokeLinejoin="round"
            className="h-3.5 w-3.5"
          >
            <path d="M4 2.5v15" />
            <path d="M4 3.5h9.5l-1.6 3 1.6 3H4" />
          </svg>
          {t("help.reportCardNudge.open")}
        </button>
      </section>

      <section className="border-b border-gray-700 px-3 py-2">
        <label className="flex items-center justify-between gap-2 text-xs text-gray-300">
          <span>{t("game:debugPanel.aiDecisionVisibility")}</span>
          <input
            type="checkbox"
            disabled={!aiDecisionDiagnosticsAvailable}
            checked={aiDecisionCaptureEnabled}
            onChange={(event) => setAiDecisionCaptureEnabled(event.target.checked)}
          />
        </label>
        {!aiDecisionDiagnosticsAvailable ? (
          <p className="mt-1 text-xs text-gray-500">{t("game:debugPanel.aiDecisionUnavailable")}</p>
        ) : null}
      </section>

      <div className="flex min-h-0 flex-1 flex-col overflow-y-auto">
        {activeTab === "actions" ? (
          <section className="flex-1 overflow-y-auto px-3 py-2">
            <DebugActions />
          </section>
        ) : (
        <>
        {/* Checkpoints */}
        <section className="border-b border-gray-800 px-3 py-2">
          <h3 className="mb-1 font-mono text-xs font-bold uppercase tracking-wider text-gray-500">
            Turn Checkpoints
          </h3>
          {rewindAdapter && rewindTargets.length > 0 ? (
            /* Server-published boundaries. Labelled from the SNAPSHOT's own
               fields — exactly like the local list below — so the label and
               the state a player gets cannot disagree.

               Gated on `length > 0` deliberately: an online table has the
               capability but a permanently empty list (the server scopes turn
               rewind to a `SingleUser` sidecar), so falling through leaves its
               behaviour byte-identical to before rather than promising a list
               that will never fill. */
            <div className="flex flex-col gap-1">
              {rewindTargets.map((target) => {
                const activePlayerName = getPlayerDisplayName(target.active_player, localPlayerId);
                const activePlayerColor = getSeatColor(
                  target.active_player,
                  gameState?.seat_order,
                );
                return (
                  <button
                    key={target.turn_number}
                    onClick={() =>
                      rewindAdapter.sendRequestTakeback({
                        kind: "turn_start",
                        turn_number: target.turn_number,
                      })}
                    className="flex min-h-11 items-center justify-between gap-2 rounded bg-gray-800 px-2 py-1 text-left text-xs transition-colors hover:bg-gray-700"
                  >
                    <span>Turn {target.turn_number}</span>
                    <span
                      className="max-w-36 truncate rounded px-1.5 py-0.5 font-semibold"
                      style={{
                        backgroundColor: `${activePlayerColor}22`,
                        color: activePlayerColor,
                      }}
                    >
                      {activePlayerName}
                    </span>
                  </button>
                );
              })}
            </div>
          ) : !canRestoreCheckpoints ? (
            /* Misleading twice over before: desktop solo-vs-AI is not
               multiplayer, and the real reason is a transport limit rather
               than a mode policy. Names the actual cause and points at the
               affordance that does work. Hardcoded rather than `t()`-wrapped:
               `client/src/i18n/README.md` lists dev/debug strings under
               "Never wrap with t()". */
            <p className="text-xs text-gray-600">
              Restore needs the in-browser engine. Use Takeback to undo your last action.
            </p>
          ) : turnCheckpoints.length === 0 ? (
            <p className="text-xs text-gray-600">No checkpoints yet (saved at turn start)</p>
          ) : (
            <div className="flex flex-col gap-1">
              {turnCheckpoints.map((cp, i) => {
                const view = persistedGameStateView(cp.state);
                const activePlayerName = getPlayerDisplayName(view.active_player, localPlayerId);
                const activePlayerColor = getSeatColor(
                  view.active_player,
                  view.seat_order ?? gameState?.seat_order,
                );
                return (
                  <button
                    key={i}
                    onClick={() => handleRestore(cp)}
                    className="flex items-center justify-between gap-2 rounded bg-gray-800 px-2 py-1 text-left text-xs transition-colors hover:bg-gray-700"
                  >
                    <span>Turn {view.turn_number}</span>
                    <span
                      className="max-w-36 truncate rounded px-1.5 py-0.5 font-semibold"
                      style={{
                        backgroundColor: `${activePlayerColor}22`,
                        color: activePlayerColor,
                      }}
                    >
                      {activePlayerName}
                    </span>
                  </button>
                );
              })}
            </div>
          )}
        </section>

        {/* Import — stays gated on `canRestoreCheckpoints`, deliberately.
            Importing an arbitrary state over a wire session is a different
            (and much larger) capability than rolling back to a state the
            server itself published, and is out of scope here. */}
        {canRestoreCheckpoints && (
          <section className="border-b border-gray-800 px-3 py-2">
            <h3 className="mb-1 font-mono text-xs font-bold uppercase tracking-wider text-gray-500">
              Import State
            </h3>
            <textarea
              ref={textareaRef}
              value={importText}
              onChange={(e) => setImportText(e.target.value)}
              placeholder="Paste GameState JSON..."
              className="w-full rounded border border-gray-700 bg-gray-800 px-2 py-1 font-mono text-xs text-gray-300 placeholder-gray-600 focus:border-blue-500 focus:outline-none"
              rows={4}
            />
            <button
              onClick={handleImport}
              disabled={!importText.trim()}
              className="mt-1 w-full rounded bg-blue-700 px-2 py-1 text-xs font-medium text-white transition-colors hover:bg-blue-600 disabled:cursor-not-allowed disabled:opacity-40"
            >
              Restore
            </button>
            <button
              onClick={() => importFileInputRef.current?.click()}
              className="mt-1 w-full rounded bg-gray-800 px-2 py-1 text-xs transition-colors hover:bg-gray-700"
            >
              Import from File
            </button>
            <input
              ref={importFileInputRef}
              type="file"
              accept=".json,.txt,.zip,application/json,text/plain,application/zip"
              onChange={handleImportFile}
              className="hidden"
            />
          </section>
        )}

        {/* Copy current state */}
        <section className="px-3 py-2">
          <button
            onClick={handleCopyState}
            disabled={!gameState}
            className="w-full rounded bg-gray-800 px-2 py-1 text-xs transition-colors hover:bg-gray-700 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {t("debug.copyDisplaySnapshot")}
          </button>
          <button
            onClick={() => handleExportGameState("display")}
            disabled={!gameState}
            className="mt-1 w-full rounded bg-gray-800 px-2 py-1 text-xs transition-colors hover:bg-gray-700 disabled:cursor-not-allowed disabled:opacity-40"
          >
            {t("game:engineLost.exportClientSnapshot")}
          </button>
          <button
            onClick={() => handleExportGameState("authoritative")}
            disabled={!canExportAuthoritative}
            className="mt-1 w-full rounded bg-gray-800 px-2 py-1 text-xs transition-colors hover:bg-gray-700 disabled:cursor-not-allowed disabled:opacity-40"
            title={t("debug.exportAuthoritativeTitle")}
          >
            {t("debug.exportAuthoritative")}
          </button>
        </section>

        {/* Audio diagnostics */}
        <section className="border-b border-gray-800 px-3 py-2">
          <h3 className="mb-1 font-mono text-xs font-bold uppercase tracking-wider text-gray-500">
            Audio
          </h3>
          <div className="flex flex-col gap-1 text-xs">
            <AudioState />
            <button
              onClick={() => audioManager.restart()}
              className="rounded bg-gray-800 px-2 py-1 text-left transition-colors hover:bg-gray-700"
            >
              Restart AudioContext
            </button>
          </div>
        </section>

        {/* Console */}
        <section className="flex min-h-0 flex-1 flex-col px-3 py-2">
          <div className="mb-1 flex items-center justify-between">
            <h3 className="font-mono text-xs font-bold uppercase tracking-wider text-gray-500">
              Console
            </h3>
            <div className="flex items-center gap-2">
              <button
                onClick={handleCopyConsole}
                className="text-[10px] text-gray-600 hover:text-gray-400"
              >
                Copy
              </button>
              <button
                onClick={handleExportZip}
                className="text-[10px] text-gray-600 hover:text-gray-400"
                title="Download visible console entries as a compressed .zip file"
              >
                Export ZIP
              </button>
              <button
                onClick={() => { consoleLogs.length = 0; setConsoleSnapshot([]); prevSnapshotLenRef.current = 0; setNewMessageCount(0); }}
                className="text-[10px] text-gray-600 hover:text-gray-400"
              >
                Clear
              </button>
            </div>
          </div>
          <div className="mb-1 flex flex-wrap gap-1">
            {CONSOLE_LEVELS.map((level) => {
              const active = enabledLevels.has(level);
              const count = consoleSnapshot.reduce((n, e) => (e.level === level ? n + 1 : n), 0);
              const activeColor =
                level === "error"
                  ? "border-red-500/60 bg-red-500/20 text-red-300"
                  : level === "warn"
                    ? "border-yellow-500/60 bg-yellow-500/20 text-yellow-300"
                    : level === "debug"
                      ? "border-gray-500/60 bg-gray-500/20 text-gray-400"
                      : "border-blue-500/60 bg-blue-500/20 text-blue-300";
              return (
                <button
                  key={level}
                  onClick={() => toggleLevel(level)}
                  className={
                    "rounded-full border px-2 py-0.5 font-mono text-[10px] uppercase tracking-wider transition-colors " +
                    (active
                      ? activeColor
                      : "border-gray-700 bg-transparent text-gray-600 hover:border-gray-600 hover:text-gray-500")
                  }
                >
                  {level} ({count})
                </button>
              );
            })}
          </div>
          <div className="relative min-h-0 flex-1">
            <div
              ref={consoleContainerRef}
              onScroll={handleConsoleScroll}
              className="h-full select-text overflow-y-auto rounded bg-black/40 p-1 font-mono text-[10px] leading-tight"
            >
              {visibleEntries.map((entry, i) => (
                <div
                  key={i}
                  className={
                    entry.level === "error"
                      ? "text-red-400"
                      : entry.level === "warn"
                        ? "text-yellow-400"
                        : entry.level === "debug"
                          ? "text-gray-600"
                          : "text-gray-400"
                  }
                >
                  {entry.message}
                </div>
              ))}
            </div>
            {showJumpToBottom && (
              <button
                onClick={scrollToBottom}
                className="absolute bottom-2 left-1/2 -translate-x-1/2 rounded-full bg-blue-700/90 px-3 py-1 text-[10px] font-medium text-white shadow-lg backdrop-blur-sm transition-colors hover:bg-blue-600"
              >
                {newMessageCount > 0
                  ? newMessageCount === 1
                    ? "1 new message"
                    : `${newMessageCount} new messages`
                  : "Jump to bottom"}
              </button>
            )}
          </div>
        </section>

        {/* Status message */}
        {status && (
          <div
            className={`mx-3 mb-2 rounded px-2 py-1 text-xs ${
              status.type === "error"
                ? "bg-red-900/50 text-red-300"
                : "bg-green-900/50 text-green-300"
            }`}
          >
            {status.message}
          </div>
        )}
        </>
        )}
      </div>
    </div>
  );
}

/** Live AudioContext state readout — refreshes every second while panel is open. */
function AudioState() {
  const [info, setInfo] = useState("");
  useEffect(() => {
    const update = () => setInfo(audioManager.diagnostics());
    update();
    const id = setInterval(update, 1000);
    return () => clearInterval(id);
  }, []);
  return <span className="text-gray-500">{info}</span>;
}
