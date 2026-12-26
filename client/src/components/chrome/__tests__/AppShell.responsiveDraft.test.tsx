import { useMemo, useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import { useConnectivityStore } from "../../../stores/connectivityStore";
import { AppShell } from "../AppShell";
import {
  useDraftShellChrome,
  type DraftShellChromeMode,
  type DraftShellTopAction,
} from "../ShellContext";

const chromeControlProps: Array<{ hideVolume?: boolean; hideLanguage?: boolean; inDraftTopRow?: boolean }> = [];
const phoneActionClick = vi.fn();
const pauseActionClick = vi.fn();
const endActionClick = vi.fn();

vi.mock("../../../hooks/useChangelog", () => ({
  useChangelog: () => ({
    hasUnread: false,
    entries: [],
    loading: false,
    failed: false,
    openAndLoad: vi.fn(),
  }),
}));
vi.mock("../../menu/MenuParticles", () => ({ SceneParticles: () => null }));
vi.mock("../../modal/WhatsNewModal", () => ({ WhatsNewModal: () => null }));
vi.mock("../CardDataLoadingBar", () => ({ CardDataLoadingBar: () => null }));
vi.mock("../ChromeControls", () => ({ ChromeControls: (props: { hideVolume?: boolean; hideLanguage?: boolean; inDraftTopRow?: boolean }) => {
  chromeControlProps.push(props);
  return <div data-testid="chrome-controls" />;
} }));
vi.mock("../Rail", () => ({ Rail: () => <nav aria-label="Desktop navigation" /> }));
vi.mock("../TabBar", () => ({ TabBar: () => <nav aria-label="Mobile navigation" /> }));
vi.mock("../SocialBar", () => ({ SocialBar: () => <div data-testid="social-bar" /> }));

function DraftChromeProbe() {
  const [mode, setMode] = useState<DraftShellChromeMode>("phone-drafting");
  const [showProgress, setShowProgress] = useState(true);
  const isDrafting = mode === "phone-drafting" || mode === "tablet-drafting";
  const phoneAction = useMemo(() => ({
    icon: <span data-testid="pod-icon" />,
    label: "Pod Draft in Progress",
    onClick: phoneActionClick,
  }), []);
  const topActions = useMemo<readonly DraftShellTopAction[]>(() => isDrafting
    ? [
      { id: "pause-resume", label: "Pause Draft", tone: "neutral", onClick: pauseActionClick },
      { id: "end-draft", label: "End Draft", tone: "danger", onClick: endActionClick },
    ]
    : [
      { id: "end-draft", label: "End Draft", tone: "danger", onClick: endActionClick },
    ], [isDrafting]);
  useDraftShellChrome(mode, isDrafting ? phoneAction : undefined, "pod", showProgress, topActions);
  return (
    <div>
      <button type="button" onClick={() => setMode("phone-drafting")}>Phone draft mode</button>
      <button type="button" onClick={() => setMode("phone-deckbuilding")}>Phone builder mode</button>
      <button type="button" onClick={() => setMode("tablet-drafting")}>Tablet mode</button>
      <button type="button" onClick={() => setMode("tablet-deckbuilding")}>Tablet builder mode</button>
      <button type="button" onClick={() => setMode("sealed-opening")}>Sealed opening mode</button>
      <button type="button" onClick={() => setShowProgress(false)}>Hide progress</button>
      <button type="button" onClick={() => setMode("default")}>Default mode</button>
    </div>
  );
}

describe("AppShell responsive draft chrome", () => {
  beforeEach(() => {
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  afterEach(() => {
    cleanup();
    chromeControlProps.length = 0;
    phoneActionClick.mockClear();
    pauseActionClick.mockClear();
    endActionClick.mockClear();
  });

  it("replaces phone navigation and socials with a top-row Home button", async () => {
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });

    render(
      <MemoryRouter initialEntries={["/draft"]}>
        <Routes>
          <Route element={<AppShell />}>
            <Route path="/draft" element={<DraftChromeProbe />} />
          </Route>
        </Routes>
      </MemoryRouter>,
    );

    await waitFor(() => expect(screen.getByRole("link", { name: "Home" })).toBeInTheDocument());
    expect(screen.getByRole("link", { name: "Home" })).toHaveTextContent("Home");
    const phoneChromeRow = screen.getByRole("link", { name: "Home" }).parentElement;
    expect(phoneChromeRow).toHaveClass(
      "min-h-[calc(env(safe-area-inset-top)+52px)]",
      "pt-[calc(env(safe-area-inset-top)+1rem)]",
    );
    fireEvent.click(screen.getByRole("button", { name: "Pod Draft in Progress" }));
    expect(phoneActionClick).toHaveBeenCalledOnce();
    expect(screen.getByTestId("pod-icon")).toBeInTheDocument();
    const phoneChromeOrder = [...phoneChromeRow!.children]
      .flatMap((element) => element.getAttribute("aria-label") ?? []);
    expect(phoneChromeOrder).toEqual(["Home", "Pod Draft in Progress", "Pause Draft", "End Draft"]);
    expect(screen.getByRole("button", { name: "Pause Draft" })).toHaveTextContent("Pause Draft");
    expect(screen.getByRole("button", { name: "End Draft" })).toHaveTextContent("End Draft");
    fireEvent.click(screen.getByRole("button", { name: "Pause Draft" }));
    fireEvent.click(screen.getByRole("button", { name: "End Draft" }));
    expect(pauseActionClick).toHaveBeenCalledOnce();
    expect(endActionClick).toHaveBeenCalledOnce();
    expect(screen.queryByText("Choose Set")).not.toBeInTheDocument();
    expect(screen.getByText("Draft")).toHaveAttribute("aria-current", "step");
    const shellSteps = document.querySelector("[data-shell-draft-steps]");
    expect(shellSteps).toHaveTextContent("Draft");
    expect(shellSteps).toHaveClass("absolute", "inset-x-0", "z-0", "justify-center", "pointer-events-none");
    expect(screen.getByRole("link", { name: "Home" })).toHaveClass("relative", "z-10");
    const offlineStatus = screen.getByRole("status");
    expect(offlineStatus.previousElementSibling).toBe(phoneChromeRow);
    expect(offlineStatus).toHaveClass("pointer-events-none", "relative");
    expect(offlineStatus).not.toHaveClass("fixed");
    expect(screen.getByText("Draft")).toHaveAttribute("aria-current", "step");
    expect(screen.queryByTestId("social-bar")).not.toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Desktop navigation" })).not.toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Mobile navigation" })).not.toBeInTheDocument();
    expect(phoneChromeRow).toContainElement(screen.getByTestId("chrome-controls"));
    expect(chromeControlProps[chromeControlProps.length - 1]).toMatchObject({
      hideVolume: true,
      inDraftTopRow: true,
      hideLanguage: true,
    });

    fireEvent.click(screen.getByRole("button", { name: "Phone builder mode" }));
    await waitFor(() => expect(screen.getByText("Build Deck")).toHaveAttribute("aria-current", "step"));
    const phoneBuilderChromeRow = screen.getByRole("link", { name: "Home" }).parentElement!;
    expect([...phoneBuilderChromeRow.children].flatMap((element) => element.getAttribute("aria-label") ?? []))
      .toEqual(["Home", "End Draft"]);
    expect(screen.queryByRole("button", { name: "Pod Draft in Progress" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pause Draft" })).not.toBeInTheDocument();
    expect(chromeControlProps.at(-1)?.inDraftTopRow).toBe(true);
    expect(phoneBuilderChromeRow).toContainElement(screen.getByTestId("chrome-controls"));

    fireEvent.click(screen.getByRole("button", { name: "Hide progress" }));
    await waitFor(() => expect(document.querySelector("[data-shell-draft-steps]")).not.toBeInTheDocument());
  });

  it("hides tablet socials while retaining navigation and restores default chrome", async () => {
    render(
      <MemoryRouter initialEntries={["/draft"]}>
        <Routes>
          <Route element={<AppShell />}>
            <Route path="/draft" element={<DraftChromeProbe />} />
          </Route>
        </Routes>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Tablet mode" }));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Home" })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Pod Draft in Progress" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Pod Draft in Progress" }));
    expect(phoneActionClick).toHaveBeenCalledOnce();
    const tabletChromeRow = screen.getByRole("button", { name: "Pod Draft in Progress" }).parentElement!;
    expect(tabletChromeRow).not.toContainElement(screen.getByTestId("chrome-controls"));
    expect([...tabletChromeRow.children].flatMap((element) => element.getAttribute("aria-label") ?? []))
      .toEqual(["Pod Draft in Progress", "Pause Draft", "End Draft"]);
    expect(screen.getByRole("button", { name: "Pause Draft" })).toHaveTextContent("Pause Draft");
    expect(screen.getByRole("button", { name: "End Draft" })).toHaveTextContent("End Draft");
    expect(document.querySelector(".menu-scene")).toHaveClass("h-dvh", "min-h-0", "overflow-y-hidden");
    expect(document.querySelector("main.shell-content")).toHaveClass("min-h-0", "overflow-hidden");
    expect(screen.queryByTestId("social-bar")).not.toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Desktop navigation" })).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Mobile navigation" })).toBeInTheDocument();
    expect(document.querySelectorAll("[data-step-arrow]")).toHaveLength(0);
    expect(chromeControlProps[chromeControlProps.length - 1]).toMatchObject({
      hideVolume: false,
      inDraftTopRow: false,
      hideLanguage: false,
    });

    fireEvent.click(screen.getByRole("button", { name: "Tablet builder mode" }));
    await waitFor(() => expect(screen.getByText("Build Deck")).toHaveAttribute("aria-current", "step"));
    expect(screen.getByRole("link", { name: "Home" })).toBeInTheDocument();
    const tabletBuilderChromeRow = screen.getByRole("link", { name: "Home" }).parentElement!;
    expect([...tabletBuilderChromeRow.children].flatMap((element) => element.getAttribute("aria-label") ?? []))
      .toEqual(["Home", "End Draft"]);
    expect(screen.queryByRole("button", { name: "Pod Draft in Progress" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pause Draft" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "End Draft" }));
    expect(endActionClick).toHaveBeenCalledOnce();

    fireEvent.click(screen.getByRole("button", { name: "Default mode" }));
    await waitFor(() => expect(screen.getByTestId("social-bar")).toBeInTheDocument());
    expect(screen.getByRole("navigation", { name: "Desktop navigation" })).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Mobile navigation" })).toBeInTheDocument();
  });

  it("bounds the sealed opening below the default chrome row, clear of the tab bar", async () => {
    render(
      <MemoryRouter initialEntries={["/draft"]}>
        <Routes>
          <Route element={<AppShell />}>
            <Route path="/draft" element={<DraftChromeProbe />} />
          </Route>
        </Routes>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Sealed opening mode" }));
    await waitFor(() => expect(document.querySelector(".menu-scene")).toHaveClass("h-dvh", "overflow-y-hidden"));
    expect(document.querySelector("main.shell-content")).toHaveClass("overflow-hidden", "max-[820px]:pb-[76px]");
    expect(screen.getByTestId("social-bar")).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Mobile navigation" })).toBeInTheDocument();
  });
});
