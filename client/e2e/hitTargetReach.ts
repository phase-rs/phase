/// <reference lib="dom" />
import { expect, type Locator } from "@playwright/test";

export type Reach = { centre: boolean; wide: boolean; tall: boolean; why?: string };
export type ReachWindow = { reachOf: (button: Element, min?: number) => Reach };

/** Ported from the entry-14 reference. Measure an unbroken span through the
 * box's centre, not a count of hit pixels that can add disjoint islands. Use
 * fractional padding-box geometry and ancestor scale, then probe every pixel
 * and a quarter pixel inside both ends to detect clipping/occlusion. */
export function installReach(): void {
  const reachOf = (button: Element, min = 44): Reach => {
    const box = button.getBoundingClientRect();
    const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
    const lands = (x: number, y: number) => {
      const hit = document.elementFromPoint(x, y);
      return !!hit && (hit === button || button.contains(hit));
    };
    const rects = [{ left: box.left, right: box.right, top: box.top, bottom: box.bottom }];
    const own = getComputedStyle(button);
    const px = (value: string) => parseFloat(value) || 0;
    const content = own.boxSizing === "content-box";
    const layoutW = px(own.width) + (content ? px(own.paddingLeft) + px(own.paddingRight) + px(own.borderLeftWidth) + px(own.borderRightWidth) : 0);
    const layoutH = px(own.height) + (content ? px(own.paddingTop) + px(own.paddingBottom) + px(own.borderTopWidth) + px(own.borderBottomWidth) : 0);
    const sx = layoutW > 0 ? box.width / layoutW : 1, sy = layoutH > 0 ? box.height / layoutH : 1;
    const left = box.left + px(own.borderLeftWidth) * sx, right = box.right - px(own.borderRightWidth) * sx;
    const top = box.top + px(own.borderTopWidth) * sy, bottom = box.bottom - px(own.borderBottomWidth) * sy;
    // HUD controls use either pseudo-element; both use absolute inset geometry.
    for (const pseudo of ["::before", "::after"]) {
      const area = getComputedStyle(button, pseudo);
      if (area.content === "none" || area.content === "normal" || area.position !== "absolute") continue;
      rects.push({
        left: left + px(area.left) * sx, right: right - px(area.right) * sx,
        top: top + px(area.top) * sy, bottom: bottom - px(area.bottom) * sy,
      });
    }
    const extent = (segments: Array<[number, number]>, centre: number) => {
      let [from, to] = [centre, centre];
      for (let grew = true; grew;) {
        grew = false;
        for (const [a, b] of segments) {
          if (a <= to && b >= from && (a < from || b > to)) {
            from = Math.min(from, a); to = Math.max(to, b); grew = true;
          }
        }
      }
      return [from, to] as const;
    };
    // Nothing past the viewport can be tapped, so a reach box that runs on beyond the screen is measured only up to its edge (a 62px
    // box 8px over the bottom edge is 54px on screen). The minimum is checked AFTER this clamp: a control under `min` on screen still fails.
    const [rx0, rx1] = extent(rects.filter((r) => r.top <= cy && r.bottom > cy).map((r) => [r.left, r.right]), cx);
    const [ry0, ry1] = extent(rects.filter((r) => r.left <= cx && r.right > cx).map((r) => [r.top, r.bottom]), cy);
    const [x0, x1] = [Math.max(rx0, 0), Math.min(rx1, innerWidth)];
    const [y0, y1] = [Math.max(ry0, 0), Math.min(ry1, innerHeight)];
    // Chromium hit-tests a 1x1px area, so a press a quarter pixel inside an end
    // can land on a neighbour that only touches it, or on the container behind.
    // Neither covers anything: accept the container, or a neighbour wholly past
    // the end, and reject one that reaches inside. The same area hides a pixel
    // lost to an ancestor's clip, so clipping is read from the boxes instead.
    const past = (x: number, y: number, outside: (other: DOMRect) => boolean) => {
      // A finger cannot land beyond the screen: a target that runs on to the viewport's edge is reached up to it, and the browser
      // hit-tests nothing in the last half pixel there.
      if (x < 0 || y < 0 || x >= innerWidth - 0.5 || y >= innerHeight - 0.5) return true;
      const hit = document.elementFromPoint(x, y);
      return !!hit && (hit.contains(button) || button.contains(hit) || outside(hit.getBoundingClientRect()));
    };
    const culprits: string[] = [];
    const describe = (node: Element | null) => node ? `${node.tagName.toLowerCase()}.${String(node.getAttribute("class") ?? "").split(" ").slice(0, 3).join(".")}${node.getAttribute("data-testid") ? `[${node.getAttribute("data-testid")}]` : ""}` : "none";
    const clipped = (axis: "x" | "y", from: number, to: number) => {
      for (let node = button.parentElement; node; node = node.parentElement) {
        const style = getComputedStyle(node);
        if ((axis === "x" ? style.overflowX : style.overflowY) === "visible") continue;
        // Overflow clips inside the border and scrollbar, at the node's scale.
        // The root's client box is the viewport, which has neither.
        if (node === document.documentElement || !(node instanceof HTMLElement)) continue;
        const box = node.getBoundingClientRect();
        const scale = axis === "x" ? box.width / node.offsetWidth || 1 : box.height / node.offsetHeight || 1;
        const start = axis === "x" ? box.left + node.clientLeft * scale : box.top + node.clientTop * scale;
        const end = start + (axis === "x" ? node.clientWidth : node.clientHeight) * scale;
        // Half a pixel: the client sizes are whole numbers.
        if (from < start - 0.5 || to > end + 0.5) { culprits.push(`clipped ${axis} by ${describe(node)} [${start.toFixed(1)},${end.toFixed(1)}] vs [${from.toFixed(1)},${to.toFixed(1)}]`); return true; }
      }
      return false;
    };
    const clear = (from: number, to: number, at: (point: number) => boolean) => {
      for (let point = from + 1; point <= to - 1; point += 1) if (!at(point)) return false;
      return true;
    };
    const result = {
      centre: lands(cx, cy),
      wide: x1 - x0 >= min && !clipped("x", x0, x1) && clear(x0, x1, (x) => lands(x, cy))
        && past(x0 + 0.25, cy, (o) => o.right <= x0 + 0.01) && past(x1 - 0.25, cy, (o) => o.left >= x1 - 0.01),
      tall: y1 - y0 >= min && !clipped("y", y0, y1) && clear(y0, y1, (y) => lands(cx, y))
        && past(cx, y0 + 0.25, (o) => o.bottom <= y0 + 0.01) && past(cx, y1 - 0.25, (o) => o.top >= y1 - 0.01),
    };
    if (result.centre && result.wide && result.tall) return result;
    // A failing target says why: extents, the clipping ancestor, and what sits on each end.
    const at = (x: number, y: number) => describe(document.elementFromPoint(x, y));
    const why = `button ${describe(button)} ${box.width.toFixed(1)}x${box.height.toFixed(1)}; extent x ${(x1 - x0).toFixed(1)} y ${(y1 - y0).toFixed(1)}; ${culprits.join("; ")}; ends L ${at(x0 + 0.25, cy)} R ${at(x1 - 0.25, cy)} T ${at(cx, y0 + 0.25)} B ${at(cx, y1 - 0.25)}`;
    return { ...result, why };
  };
  (window as unknown as ReachWindow).reachOf = reachOf;
}

/** `min` is 44 unless the design sets a lower floor for the control (the row at a mouse below 1500px). */
export async function expectReach44(targets: Locator, min = 44): Promise<void> {
  const count = await targets.count();
  expect(count, "reach checks need mounted targets").toBeGreaterThan(0);
  await targets.page().evaluate(installReach);
  await expect.poll(() => targets.evaluateAll((buttons, floor) => buttons.map((button) =>
    (window as unknown as ReachWindow).reachOf(button, floor),
  ), min)).toEqual(Array.from({ length: count }, () => ({ centre: true, wide: true, tall: true })));
}
