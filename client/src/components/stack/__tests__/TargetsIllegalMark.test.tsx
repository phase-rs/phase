import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import i18n from "i18next";

import { TargetsIllegalMark } from "../TargetsIllegalMark.tsx";
import en from "../../../i18n/locales/en/game.json";
import de from "../../../i18n/locales/de/game.json";
import es from "../../../i18n/locales/es/game.json";
import fr from "../../../i18n/locales/fr/game.json";
import it_ from "../../../i18n/locales/it/game.json";
import ja from "../../../i18n/locales/ja/game.json";
import pl from "../../../i18n/locales/pl/game.json";
import pt from "../../../i18n/locales/pt/game.json";
import zh from "../../../i18n/locales/zh/game.json";

const CATALOGS = { en, de, es, fr, it: it_, ja, pl, pt, zh } as const;

afterEach(async () => {
  cleanup();
  await i18n.changeLanguage("en");
});

describe("TargetsIllegalMark", () => {
  it.each([
    ["en", "All targets illegal"],
    ["de", "Alle Ziele illegal"],
    ["es", "Todos los objetivos son ilegales"],
    ["fr", "Toutes les cibles sont illégales"],
    ["it", "Tutti i bersagli sono illegali"],
    ["ja", "すべての対象が不適正"],
    ["pl", "Wszystkie cele są nielegalne"],
    ["pt", "Todos os alvos são ilegais"],
    ["zh", "所有目标均不合法"],
  ] as const)("shows the translated mark in %s, hidden from assistive tech", async (language, text) => {
    i18n.addResourceBundle(language, "game", CATALOGS[language], true, true);
    await i18n.changeLanguage(language);

    const { container } = render(<TargetsIllegalMark />);

    const label = screen.getByText(text);
    expect(label).toBeInTheDocument();
    expect(label.closest('[aria-hidden="true"]')).not.toBeNull();
    expect(container.firstElementChild).toHaveClass("pointer-events-none");
  });

  it("adds the outline only when asked", () => {
    const { container, rerender } = render(<TargetsIllegalMark />);
    expect(container.firstElementChild?.className).not.toContain("rounded-[8px]");
    expect(container.firstElementChild?.className).not.toContain("border-[rgba(255,255,255,0.55)]");

    rerender(<TargetsIllegalMark outline />);
    expect(container.firstElementChild?.className).toContain("rounded-[8px]");
    expect(container.firstElementChild?.className).toContain("border-[rgba(255,255,255,0.55)]");
  });

  it("sizes the text from the card width: 11px at 142px and wider, 9px below", () => {
    const { rerender } = render(<TargetsIllegalMark cardSize={{ width: 112, height: 156 }} />);
    const pill = () => screen.getByText("All targets illegal").parentElement as HTMLElement;
    const glyph = () => pill().querySelector("svg")!;

    expect(pill().style.fontSize).toBe("9px");
    expect(glyph()).toHaveAttribute("width", "15");
    expect(glyph()).toHaveAttribute("height", "15");
    const narrowPadding = pill().style.padding;
    const narrowGlyph = glyph().getAttribute("width");

    rerender(<TargetsIllegalMark cardSize={{ width: 141, height: 217 }} />);
    expect(pill().style.fontSize).toBe("9px");

    rerender(<TargetsIllegalMark cardSize={{ width: 142, height: 220 }} />);
    expect(pill().style.fontSize).toBe("11px");
    expect(glyph()).toHaveAttribute("width", "18");
    expect(glyph()).toHaveAttribute("height", "18");
    expect(pill().style.padding).not.toBe(narrowPadding);
    expect(narrowGlyph).not.toBe("18");

    rerender(<TargetsIllegalMark cardSize={{ width: 240, height: 335 }} />);
    expect(pill().style.fontSize).toBe("11px");

    rerender(<TargetsIllegalMark />);
    expect(pill().style.fontSize).toBe("11px");
    expect(screen.getByText("All targets illegal")).toHaveClass("break-words");
  });

  it("draws the crosshair-with-slash glyph", () => {
    const { container } = render(<TargetsIllegalMark />);
    const svg = container.querySelector("svg")!;
    expect(svg).toHaveAttribute("viewBox", "0 0 24 24");
    expect(svg).toHaveAttribute("stroke", "currentColor");
    expect(svg).toHaveAttribute("stroke-width", "2");
    expect(svg).toHaveAttribute("stroke-linecap", "round");
    expect(svg.querySelector("circle")).toHaveAttribute("cx", "12");
    expect(svg.querySelector("circle")).toHaveAttribute("cy", "12");
    expect(svg.querySelector("circle")).toHaveAttribute("r", "6.5");
    expect([...svg.querySelectorAll("path")].map((path) => path.getAttribute("d"))).toEqual([
      "M12 1.5v4M12 18.5v4M1.5 12h4M18.5 12h4",
      "M4.5 4.5l15 15",
    ]);
  });
});
