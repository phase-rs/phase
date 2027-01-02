import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { TurnBanner } from "../../components/animation/TurnBanner";
import { useUiStore } from "../../stores/uiStore";
import type { ArcadeStyle } from "../uiStyle";

const motion = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motion.reduced,
}));

const STYLES: ArcadeStyle[] = ["versus", "empress", "dungeon", "crimson"];
const css = (name: string) => readFileSync(resolve(__dirname, `../styles/${name}.css`), "utf8");

describe.each(["base", ...STYLES])("%s.css", (name) => {
  it("times every animation and transition by the animation speed", () => {
    const timed = css(name).match(/(?<![\w-])(?:animation|transition):[^;}]*/g)!;
    for (const declaration of timed) {
      // No length is left once every calc() that a pace multiplies is taken out.
      const unpaced = declaration.replace(/calc\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\* var\(--(?:fx|st)-pace\)\)/g, "");
      expect(unpaced, declaration).not.toMatch(/\d(?:ms|s)\b/);
    }
    expect(timed.length).toBeGreaterThan(0);
  });
});

describe("the turn banner's title", () => {
  afterEach(() => {
    cleanup();
    motion.reduced = false;
    document.head.querySelectorAll("[data-test-sheet]").forEach((sheet) => sheet.remove());
    document.documentElement.removeAttribute("data-ui-style");
    useUiStore.setState({ showTurnBanner: false });
  });

  const luminance = (hex: string) => {
    const full = hex.length === 4 ? [...hex.slice(1)].map((digit) => digit + digit).join("") : hex.slice(1);
    const [r, g, b] = [0, 2, 4].map((at) => {
      const part = parseInt(full.slice(at, at + 2), 16) / 255;
      return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };

  const titleColor = (style: ArcadeStyle, yours: boolean) => {
    const sheet = document.createElement("style");
    sheet.dataset.testSheet = "";
    sheet.textContent = css(style);
    document.head.append(sheet);
    document.documentElement.dataset.uiStyle = style;
    act(() => useUiStore.setState({ showTurnBanner: true, turnBannerText: "TURN", turnBannerNumber: 3, turnBannerIsYours: yours }));
    render(<TurnBanner />);
    return getComputedStyle(document.querySelector(".turn-banner__title")!).color;
  };

  // With reduced motion there is no strip: the title stands on the dimmed board.
  it.each(STYLES.flatMap((style) => [[style, true], [style, false]] as const))(
    "is light on the dark board with reduced motion (%s, yours: %s)", (style, yours) => {
      motion.reduced = true;
      const color = titleColor(style, yours);
      expect(document.querySelector(".turn-banner__strip")).toBeNull();
      expect((luminance(color) + 0.05) / 0.05).toBeGreaterThan(7);
    });

  it("is dark on the Versus style's light strip", () => {
    expect(luminance(titleColor("versus", true))).toBeLessThan(0.02);
    expect(document.querySelector(".turn-banner__strip")).not.toBeNull();
  });
});
