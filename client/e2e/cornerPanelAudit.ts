// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { expect, type Page } from "@playwright/test";

/**
 * expect() with a label that follows the matcher's own message. Playwright prepends a custom expect() message, and mcheck's
 * red-leg gate counts a failure as an assertion only when the error text starts with "expect(", so the label goes after it.
 */
export function labelled<T>(value: T, label: string): ReturnType<typeof expect<T>> {
  const wrap = (target: object): object => new Proxy(target, {
    get(obj, key) {
      const member: unknown = Reflect.get(obj, key);
      if (key === "not") return wrap(member as object);
      if (typeof member !== "function") return member;
      return (...args: unknown[]) => {
        try {
          return Reflect.apply(member, obj, args);
        } catch (error) {
          if (error instanceof Error) error.message += `\n(${label})`;
          throw error;
        }
      };
    },
  });
  return wrap(expect(value)) as unknown as ReturnType<typeof expect<T>>;
}

/** Runs in the page: boxes and text measurements of the corner panel. */
export function measurePanel() {
  const rect = (el: Element | null) => {
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height };
  };
  const panel = document.querySelector("[data-action-button-panel]");
  const textNodes = (root: Element) => {
    const out: Text[] = [];
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      const node = n as Text;
      if (!node.textContent?.trim()) continue;
      if (node.parentElement?.closest("[role=tooltip]")) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      if (range.getClientRects().length === 0) continue;
      out.push(node);
    }
    return out;
  };
  const buttonInfo = (el: HTMLElement) => {
    const br = el.getBoundingClientRect();
    const words: { word: string; lines: number; outside: boolean }[] = [];
    const tops = new Set<number>();
    for (const node of textNodes(el)) {
      const text = node.textContent ?? "";
      for (const m of text.matchAll(/\S+/g)) {
        const range = document.createRange();
        range.setStart(node, m.index!);
        range.setEnd(node, m.index! + m[0].length);
        const rects = Array.from(range.getClientRects()).filter((r) => r.width > 0);
        const rowTops = new Set(rects.map((r) => Math.round(r.top / 4)));
        for (const r of rects) tops.add(Math.round(r.top));
        const outside = rects.some((r) => r.left < br.left - 0.5 || r.right > br.right + 0.5 || r.top < br.top - 0.5 || r.bottom > br.bottom + 0.5);
        words.push({ word: m[0], lines: rowTops.size, outside });
      }
    }
    const lineTops = Array.from(tops).sort((a, b) => a - b).reduce<number[]>((acc, t) => (acc.length && t - acc[acc.length - 1] < 5 ? acc : [...acc, t]), []);
    const cs = getComputedStyle(el);
    return {
      name: el.getAttribute("aria-label") || el.innerText.replace(/\s+/g, " ").trim(),
      title: el.getAttribute("title"),
      text: el.innerText.replace(/\s+/g, " ").trim(),
      box: rect(el),
      fontSize: cs.fontSize,
      scrollW: el.scrollWidth, clientW: el.clientWidth, scrollH: el.scrollHeight, clientH: el.clientHeight,
      overflowX: el.scrollWidth > el.clientWidth, overflowY: el.scrollHeight > el.clientHeight,
      lineCount: lineTops.length,
      brokenWords: words.filter((w) => w.lines > 1).map((w) => w.word),
      outsideWords: words.filter((w) => w.outside).map((w) => w.word),
      disabled: (el as HTMLButtonElement).disabled === true,
      glyphs: Array.from(el.querySelectorAll("svg, img")).filter((g) => !g.closest("[role=tooltip]")).map((g) => {
        const r = g.getBoundingClientRect();
        const wordRects: DOMRect[] = [];
        for (const node of textNodes(el)) {
          const range = document.createRange(); range.selectNodeContents(node);
          wordRects.push(...Array.from(range.getClientRects()).filter((q) => q.width > 0));
        }
        const overlapsText = wordRects.some((q) => r.left < q.right - 0.5 && r.right > q.left + 0.5 && r.top < q.bottom - 0.5 && r.bottom > q.top + 0.5);
        return { w: r.width, h: r.height, inside: r.left >= br.left - 0.5 && r.right <= br.right + 0.5 && r.top >= br.top - 0.5 && r.bottom <= br.bottom + 0.5, overlapsText };
      }),
    };
  };
  const rows = panel ? Array.from(panel.children).map((child) => {
    const kind = child.classList.contains("corner-action-offers") ? "offers" : child.classList.contains("corner-action-secondary") ? "secondary"
      : child.classList.contains("corner-action-primary") ? "primary" : "other";
    const buttons = child.tagName === "BUTTON" ? [child as HTMLElement] : Array.from(child.querySelectorAll("button")) as HTMLElement[];
    return { kind, box: rect(child), scroll: { scrollH: child.scrollHeight, clientH: child.clientHeight }, buttons: buttons.map(buttonInfo),
      text: child.tagName !== "BUTTON" && buttons.length === 0 ? (child as HTMLElement).innerText.replace(/\s+/g, " ").trim() : undefined };
  }) : [];
  const right = document.querySelector("[data-mobile-action-right]");
  const active = document.activeElement;
  const logRegion = document.querySelector('[aria-label="Game log panel"]');
  const hits: { x: number; y: number; label: string | null }[] = [];
  for (const el of (panel ? Array.from(panel.querySelectorAll("button:not(.corner-action-fading *)")) : []) as HTMLElement[]) {
    const r = el.getBoundingClientRect();
    if (r.width === 0) continue;
    for (const [x, y] of [[r.x + r.width / 2, r.y + r.height / 2], [r.x + 3, r.y + r.height / 2], [r.x + r.width - 3, r.y + r.height / 2], [r.x + r.width / 2, r.y + 3], [r.x + r.width / 2, r.y + r.height - 3]]) {
      const hit = document.elementFromPoint(x, y)?.closest("button") ?? null;
      hits.push({ x: Math.round(x * 10) / 10, y: Math.round(y * 10) / 10, label: hit ? (hit.getAttribute("aria-label") || (hit as HTMLElement).innerText.replace(/\s+/g, " ").trim()) : null });
    }
  }
  return {
    hits,
    viewport: { w: window.innerWidth, h: window.innerHeight },
    panel: rect(panel), right: rect(right), rows,
    // The panel's own content edges (inside its border and padding), measured on the panel, not on any band or button.
    // How much the rail's transform scale paints the panel larger than its layout size (1 when it is not scaled).
    scale: panel && (panel as HTMLElement).offsetWidth > 0 ? panel.getBoundingClientRect().width / (panel as HTMLElement).offsetWidth : 1,
    inner: panel ? (() => {
      const r = panel.getBoundingClientRect(), c = getComputedStyle(panel);
      // The rail can sit under a transform scale, which scales the box but not the computed border and padding.
      const k = (panel as HTMLElement).offsetWidth > 0 ? r.width / (panel as HTMLElement).offsetWidth : 1;
      const left = r.left + k * (Number.parseFloat(c.borderLeftWidth) + Number.parseFloat(c.paddingLeft));
      const right = r.right - k * (Number.parseFloat(c.borderRightWidth) + Number.parseFloat(c.paddingRight));
      return { left, right };
    })() : null,
    buttons: panel ? (Array.from(panel.querySelectorAll("button:not(.corner-action-fading *)")) as HTMLElement[]).filter((b) => b.getBoundingClientRect().width > 0).map(buttonInfo) : [],
    panelStyle: panel ? (() => { const c = getComputedStyle(panel); return { paddingTop: c.paddingTop, gap: c.rowGap, border: c.borderTopWidth }; })() : null,
    activeInfo: active ? { tag: active.tagName, text: (active as HTMLElement).innerText?.replace(/\s+/g, " ").trim(), fv: active.matches(":focus-visible"), boxShadow: getComputedStyle(active).boxShadow, outline: getComputedStyle(active).outlineStyle, box: rect(active) } : null,
    others: panel ? Array.from(document.querySelectorAll("[data-stack-entry], [data-object-id], [data-hud-plate], [role=dialog]")).filter((e) => !panel.contains(e) && e.getBoundingClientRect().width > 0 && getComputedStyle(e).visibility !== "hidden" && getComputedStyle(e).display !== "none").map((e) => ({ tag: e.tagName, id: e.getAttribute("data-object-id") ?? (e.hasAttribute("data-stack-entry") ? "stack-entry" : e.getAttribute("role") ?? e.getAttribute("data-testid")), zone: e.closest("[data-flex-zone]")?.getAttribute("data-flex-zone") ?? (e.hasAttribute("data-stack-entry") ? "stack" : e.hasAttribute("data-hud-plate") ? "hud" : e.getAttribute("role")), box: rect(e) })) : [],
    neighbors: right && panel ? Array.from(right.querySelectorAll("*")).filter((e) => !panel.contains(e) && !e.contains(panel) && e.children.length === 0 && e.getBoundingClientRect().width > 0 && getComputedStyle(e).visibility !== "hidden").slice(0, 40).map((e) => ({ tag: e.tagName, text: ((e as HTMLElement).innerText ?? "").slice(0, 30), box: rect(e) })) : [],
    logVisible: !!logRegion && (logRegion as HTMLElement).offsetParent !== null,
    // Elements other than the panel's own that sit in the rail column.
    railSiblings: right ? Array.from(right.querySelectorAll("[data-action-button-panel]")).length : 0,
  };
}


export type PanelMeasure = ReturnType<typeof measurePanel>;
type Box = { x: number; y: number; w: number; h: number };

const intersects = (a: Box, b: Box, tolerance = 1) =>
  a.x < b.x + b.w - tolerance && b.x < a.x + a.w - tolerance && a.y < b.y + b.h - tolerance && b.y < a.y + a.h - tolerance;

export async function measureCornerPanel(page: Page): Promise<PanelMeasure> {
  return page.evaluate(measurePanel);
}

/**
 * The defects Howard's review named, as asserts: no mid-word break, no clipped or
 * overflowing label, text at least as large as main's, nothing overlapping, the
 * panel inside the viewport, equal heights in a row, and 44px coarse targets.
 * Engine offers past the visible rows sit inside their scroller, which clips them
 * a whole row at a time; they are checked after they are scrolled into view.
 */
/**
 * `handRow: false` leaves out the hand row's clearance only. Main's 768px portrait rail reaches the hand row over a stack in
 * every language, English included (checked on main e19c9d1f6e), so a check of the words there must not fail on that.
 */
export function expectCleanPanel(m: PanelMeasure, { touch, handRow = true }: { touch: boolean; handRow?: boolean }) {
  labelled(m.panel, "the panel exists").not.toBeNull();
  const panel = m.panel!;
  labelled(panel.x, "panel inside the viewport (left)").toBeGreaterThanOrEqual(-0.5);
  labelled(panel.y, "panel inside the viewport (top)").toBeGreaterThanOrEqual(-0.5);
  labelled(panel.x + panel.w, "panel inside the viewport (right)").toBeLessThanOrEqual(m.viewport.w + 0.5);
  labelled(panel.y + panel.h, "panel inside the viewport (bottom)").toBeLessThanOrEqual(m.viewport.h + 0.5);
  // 10px everywhere: beside the slim bar the screen-sized panel's labels run from 11px at 1366px wide to 12px at
  // 1920px, and its rows have fixed heights (24px and 28px at 768px tall). A label too long for its button is drawn
  // smaller, down to 10px, the floor of the slim bar's step names (useCornerLabelFit): at 12px a label wrapped to two
  // lines needs about 30.8px, more than the row has.
  const minFont = 10;
  const seen = shownInOffers(m);
  const shown = m.buttons.filter(seen);
  labelled(shown.length, "some control is shown").toBeGreaterThan(0);
  for (const button of m.buttons) {
    const name = button.name;
    labelled(button.brokenWords, `"${name}": no word breaks across lines`).toEqual([]);
    labelled(button.outsideWords, `"${name}": every word is inside its button`).toEqual([]);
    // 1px is the disabled button's dimmed fill, drawn over its own border; no text is ever outside (above).
    labelled(button.scrollW, `"${name}" does not overflow sideways`).toBeLessThanOrEqual(button.clientW + 1);
    labelled(button.scrollH, `"${name}" does not overflow vertically`).toBeLessThanOrEqual(button.clientH + 1);
    labelled(Number.parseFloat(button.fontSize), `"${name}" text size`).toBeGreaterThanOrEqual(minFont);
    for (const glyph of button.glyphs) {
      labelled(glyph.inside, `"${name}": glyph inside the button`).toBe(true);
      labelled(glyph.overlapsText, `"${name}": glyph does not cover text`).toBe(false);
    }
    if (/^(End turn|Pass All)/.test(button.text)) labelled(button.lineCount, `${button.text} stays on one line`).toBe(1);
  }
  for (const button of shown) {
    const b = button.box!;
    labelled(b.x, `"${button.name}" inside the panel`).toBeGreaterThanOrEqual(panel.x - 0.5);
    expect(b.x + b.w).toBeLessThanOrEqual(panel.x + panel.w + 0.5);
    expect(b.y).toBeGreaterThanOrEqual(panel.y - 0.5);
    expect(b.y + b.h).toBeLessThanOrEqual(panel.y + panel.h + 0.5);
    if (touch) {
      labelled(b.w, `"${button.name}" is a 44px target wide`).toBeGreaterThanOrEqual(43.5);
      labelled(b.h, `"${button.name}" is a 44px target tall`).toBeGreaterThanOrEqual(43.5);
    }
  }
  // Whatever the tree says, the pointer at the centre and just inside each edge of every shown button lands on that button.
  // A disabled button takes no pointer by design (the corner's disabled look), so only live ones are hit-tested.
  for (const button of shown.filter((entry) => !entry.disabled)) {
    const b = button.box!;
    const points = [[b.x + b.w / 2, b.y + b.h / 2], [b.x + 3, b.y + b.h / 2], [b.x + b.w - 3, b.y + b.h / 2], [b.x + b.w / 2, b.y + 3], [b.x + b.w / 2, b.y + b.h - 3]];
    for (const [x, y] of points) {
      const hit = m.hits.find((entry) => entry.x === Math.round(x * 10) / 10 && entry.y === Math.round(y * 10) / 10);
      labelled(hit?.label, `the pointer at ${x.toFixed(0)},${y.toFixed(0)} lands on "${button.name}"`).toBe(button.name);
    }
  }
  for (let i = 0; i < shown.length; i++) for (let j = i + 1; j < shown.length; j++) {
    labelled(intersects(shown[i].box!, shown[j].box!), `"${shown[i].name}" and "${shown[j].name}" do not overlap`).toBe(false);
  }
  for (const row of m.rows.filter((r) => r.kind === "secondary" && r.buttons.length > 1)) {
    const tops = new Set(row.buttons.map((b) => Math.round(b.box!.y * 10)));
    const lefts = new Set(row.buttons.map((b) => Math.round(b.box!.x * 10)));
    const widths = new Set(row.buttons.map((b) => Math.round(b.box!.w * 10)));
    const heights = new Set(row.buttons.map((b) => Math.round(b.box!.h * 10)));
    // Side by side they share one top; on a 152px portrait rail they stack, sharing one left edge and width.
    labelled(tops.size === 1 || (lefts.size === 1 && widths.size === 1), "buttons of the secondary row sit side by side or stack in one column").toBe(true);
    labelled(heights.size, "buttons of a row share one height").toBe(1);
  }
  // DOM order is reading order: each next control is below, or to the right on the same row.
  for (let i = 0; i + 1 < shown.length; i++) {
    const a = shown[i].box!, b = shown[i + 1].box!;
    labelled(b.y > a.y + 2 || (Math.abs(b.y - a.y) <= 2 && b.x >= a.x - 1), `"${shown[i].name}" then "${shown[i + 1].name}" reads in DOM order`).toBe(true);
  }
  expectBandsFillPanel(m);
  // The rail floats over the board by design, so battlefield cards under it are not a defect;
  // the stack, the hand, the player's plate and dialogs must stay clear of it.
  const clearOf = ["stack", "stackPanel", "hud", "playerHud", "dialog", ...(handRow ? ["playerHandRow"] : [])];
  for (const other of m.others.filter((o) => clearOf.includes(o.zone ?? ""))) {
    labelled(intersects(panel, other.box!), `the panel clears ${other.tag} ${other.id} (${other.zone})`).toBe(false);
  }
}

/** True for a button that is not an offer scrolled out of the offers list's visible rows. */
function shownInOffers(m: PanelMeasure) {
  const offers = m.rows.find((row) => row.kind === "offers");
  const offerKeys = new Set((offers?.buttons ?? []).map((button) => `${button.box!.x},${button.box!.y}`));
  return (button: { box: Box | null }) => {
    if (!offers || !offerKeys.has(`${button.box!.x},${button.box!.y}`)) return true;
    const o = offers.box!, b = button.box!;
    return b.y + b.h > o.y + 0.5 && b.y < o.y + o.h - 0.5;
  };
}

/** The panel is bands, top to bottom, each filling the panel's inner width. Safe under a rail transform scale. */
export function expectBandsFillPanel(m: PanelMeasure) {
  const seen = shownInOffers(m);
  // The panel is bands, top to bottom: engine offers, the primary, then the secondary row; each band starts below the one before,
  // and the primary and offer buttons fill their band's width. A row layout, or centred content-width buttons, fails here.
  const bands = ["offers", "primary", "secondary"]
    .map((kind) => m.rows.find((row) => row.kind === kind))
    .filter((row): row is NonNullable<typeof row> => row != null && row.box != null && row.buttons.length > 0);
  // These expects carry no custom message: mcheck's red-leg gate counts a failure as an assertion only when the error starts
  // with expect(, so the context (which band, which edge) sits in a labelled value that the diff prints.
  for (let i = 0; i + 1 < bands.length; i++) {
    const a = bands[i], b = bands[i + 1];
    const gap = b.box!.y - (a.box!.y + a.box!.h);
    expect({ below: a.kind, band: b.kind, overlap: gap >= -0.5 ? 0 : Math.round(gap) }).toEqual({ below: a.kind, band: b.kind, overlap: 0 });
  }
  // The primary is its own band (the band is the button), and an offers wrapper could be narrower than the panel, so each
  // band is measured against the panel's inner edges, which neither of them sets. A narrowed or centred band fails here.
  expect(m.inner).not.toBeNull();
  const off = (delta: number) => (Math.abs(delta) <= 1 ? 0 : Math.round(delta));
  for (const band of bands) {
    const left = off(band.box!.x - m.inner!.left), right = off(band.box!.x + band.box!.w - m.inner!.right);
    expect({ band: band.kind, leftEdgeOffBy: left, rightEdgeOffBy: right }).toEqual({ band: band.kind, leftEdgeOffBy: 0, rightEdgeOffBy: 0 });
    // The secondary buttons fill their row between them, so a lone or capped button cannot leave part of it empty.
    if (band.kind === "secondary") {
      const first = off(Math.min(...band.buttons.map((b) => b.box!.x)) - band.box!.x);
      const last = off(Math.max(...band.buttons.map((b) => b.box!.x + b.box!.w)) - (band.box!.x + band.box!.w));
      expect({ row: "secondary", emptyOnLeft: first, emptyOnRight: last }).toEqual({ row: "secondary", emptyOnLeft: 0, emptyOnRight: 0 });
    }
    // The primary band is its own button, so it is covered by the edge checks above. Buttons share the secondary band side by
    // side, so only the offers' buttons are held to the band's width, each on its own row.
    if (band.kind !== "offers") continue;
    for (const button of band.buttons.filter((entry) => seen(entry))) {
      const short = button.box!.w >= band.box!.w - 1.5 ? 0 : Math.round(button.box!.w - band.box!.w);
      expect({ button: button.name, shortOfBand: short }).toEqual({ button: button.name, shortOfBand: 0 });
    }
  }
}
