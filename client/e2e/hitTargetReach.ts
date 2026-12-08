/// <reference lib="dom" />
import { expect, type Locator } from "@playwright/test";

export type Reach = { centre: boolean; wide: boolean; tall: boolean };
export type ReachWindow = { reachOf: (button: Element) => Reach };

/** Ported from the entry-14 reference. Measure an unbroken span through the
 * box's centre, not a count of hit pixels that can add disjoint islands. Use
 * fractional padding-box geometry and ancestor scale, then probe every pixel
 * and a quarter pixel inside both ends to detect clipping/occlusion. */
export function installReach(): void {
  const reachOf = (button: Element): Reach => {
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
    const [x0, x1] = extent(rects.filter((r) => r.top <= cy && r.bottom > cy).map((r) => [r.left, r.right]), cx);
    const [y0, y1] = extent(rects.filter((r) => r.left <= cx && r.right > cx).map((r) => [r.top, r.bottom]), cy);
    const clear = (from: number, to: number, at: (point: number) => boolean) => {
      for (let point = from + 1; point <= to - 1; point += 1) if (!at(point)) return false;
      return at(from + 0.25) && at(to - 0.25);
    };
    return {
      centre: lands(cx, cy),
      wide: x1 - x0 >= 44 && clear(x0, x1, (x) => lands(x, cy)),
      tall: y1 - y0 >= 44 && clear(y0, y1, (y) => lands(cx, y)),
    };
  };
  (window as unknown as ReachWindow).reachOf = reachOf;
}

export async function expectReach44(targets: Locator): Promise<void> {
  const count = await targets.count();
  expect(count, "reach checks need mounted targets").toBeGreaterThan(0);
  await targets.page().evaluate(installReach);
  await expect.poll(() => targets.evaluateAll((buttons) => buttons.map((button) =>
    (window as unknown as ReachWindow).reachOf(button),
  ))).toEqual(Array.from({ length: count }, () => ({ centre: true, wide: true, tall: true })));
}
