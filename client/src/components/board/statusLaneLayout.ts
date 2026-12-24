const CARD = "[data-permanent-card]";
const SCROLLPORT = "[data-card-swing-clip], [data-opponent-rows-scroller]";
/** A seat that is trying a size under its still picture (useFitSeatZoom). */
const HELD_SEAT = "data-seat-held";
const GUTTER = 0.5;

type Rect = Pick<DOMRect, "left" | "right" | "top" | "bottom">;
interface CardBounds {
  box: Rect;
  visibleBox: Rect | null;
  scrollport: Element | null;
}

function intersect(box: Rect, clip: Rect): Rect | null {
  const left = Math.max(box.left, clip.left);
  const right = Math.min(box.right, clip.right);
  const top = Math.max(box.top, clip.top);
  const bottom = Math.min(box.bottom, clip.bottom);
  if (right <= left || bottom <= top) return null;
  if (left === box.left && right === box.right && top === box.top && bottom === box.bottom) return box;
  return { left, right, top, bottom };
}
interface StatusLaneBoard {
  lanes: Map<HTMLElement, { card: HTMLElement; trigger: HTMLButtonElement }>;
  resize: ResizeObserver;
  invalidate(): void;
  dispose(): void;
}

function recordLaneInset(
  lane: HTMLElement, trigger: HTMLButtonElement, card: HTMLElement,
  cards: ReadonlyMap<Element, CardBounds>, scrollports: ReadonlyMap<Element, Rect>,
) {
  const angle = Number(card.dataset.tapAngle ?? 0);
  // At a quarter turn the local bottom is a side edge, not the gap between rows.
  if (angle >= 45) return null;
  const bounds = cards.get(card);
  const own = bounds?.box;
  const scrollport = bounds?.scrollport ? scrollports.get(bounds.scrollport) : undefined;
  if (own && scrollport && (own.top >= scrollport.bottom || own.bottom <= scrollport.top)) return null;
  const style = getComputedStyle(lane);
  // Its own axes: a tilted lane's bounding box is never empty.
  const hasRoom = parseFloat(style.width) > 0 && parseFloat(style.height) > 0;
  const current = parseFloat(style.bottom);
  const nominal = parseFloat(style.getPropertyValue("--status-rest-bottom"));
  const pill = trigger.getBoundingClientRect();
  // A pill keeps its last size in a lane without room, where its place says nothing. Drop the inset: it may be what took the room.
  if (!own || !hasRoom || !pill.width || !pill.height || !Number.isFinite(current) || !Number.isFinite(nominal)) {
    return lane.style.getPropertyValue("--status-measured-bottom") ? null : undefined;
  }
  const transform = getComputedStyle(card).transform;
  const radians = angle * Math.PI / 180;
  const matrix = transform === "none" ? null : new DOMMatrixReadOnly(transform);
  if (matrix && matrix.d <= Math.abs(matrix.c)) return null;
  const scale = lane.currentCSSZoom || 1;
  const downY = (matrix?.d ?? Math.cos(radians)) * scale;
  if (downY <= 0) return null;
  const shiftY = (current - nominal) * downY;
  const y = pill.bottom + shiftY;
  const top = pill.top + shiftY;
  const mid = (own.top + own.bottom) / 2;
  const downX = (matrix?.c ?? -Math.sin(radians)) * scale;
  const shiftX = (current - nominal) * downX;
  const fan = card.closest("[data-staggered-group]");
  let limit = Infinity;
  for (const [other, obstacle] of cards) {
    if (!obstacle.visibleBox || other === card || card.contains(other) || (fan && fan.contains(other))) continue;
    // Visible cards under the same clip keep their existing relative lane geometry.
    const box = obstacle.scrollport === bounds?.scrollport ? obstacle.box : obstacle.visibleBox;
    // Use the face's horizontal span so moving up a tilted face cannot sweep into a missed corner.
    if (box.right <= own.left || box.left >= own.right || box.bottom <= top) continue;
    if (box.top < mid) {
      // Adjacent cards may tilt into the same gap. In that case keep the lip on the face.
      if (pill.right + shiftX > box.left && pill.left + shiftX < box.right) {
        limit = Math.min(limit, y - (2 - nominal) * downY);
      }
      continue;
    }
    limit = Math.min(limit, box.top - GUTTER);
  }
  const pt = card.querySelector<HTMLElement>(":scope > [data-permanent-pt], :scope > div > div > [data-permanent-pt]");
  if (pt) {
    const ptBox = pt.getBoundingClientRect();
    if (pill.right + shiftX > ptBox.left && pill.left + shiftX < ptBox.right) limit = Math.min(limit, ptBox.top - GUTTER);
  }
  if (scrollport) limit = Math.min(limit, scrollport.bottom - GUTTER);
  const inset = Math.ceil(nominal + Math.max(0, (y - limit) / downY) - 0.01);
  if (inset <= current) return `${inset}px`;

  const box = lane.getBoundingClientRect();
  // Remove the projected width from both bounding boxes before comparing local heights.
  const widthSlope = Math.abs(matrix ? matrix.b / matrix.a : Math.tan(radians));
  const spareHeight = (box.height - pill.height - (box.width - pill.width) * widthSlope)
    / (downY - Math.abs(downX) * widthSlope);
  return `${Math.min(inset, Math.floor(current + spareHeight))}px`;
}

/** Sample each board once per frame. Read every face before writing any lane inset. */
function statusLaneBoard(root: Element): StatusLaneBoard {
  const lanes = new Map<HTMLElement, { card: HTMLElement; trigger: HTMLButtonElement }>();
  const observed = new Set<Element>();
  let frame = 0;
  function layout() {
    frame = 0;
    const cards = new Map<Element, CardBounds>();
    const scrollports = new Map<Element, Rect>();
    for (const card of root.querySelectorAll(CARD)) {
      const box = card.getBoundingClientRect();
      if (box.width && box.height) {
        const scrollport = card.closest(SCROLLPORT);
        let visibleBox: Rect | null = box;
        for (let port = scrollport; port && visibleBox; port = port.parentElement?.closest(SCROLLPORT) ?? null) {
          let clip = scrollports.get(port);
          if (!clip) {
            clip = port.getBoundingClientRect();
            scrollports.set(port, clip);
          }
          visibleBox = intersect(visibleBox, clip);
        }
        cards.set(card, { box, visibleBox, scrollport });
      }
      if (!observed.has(card)) {
        observed.add(card);
        resize.observe(card);
      }
    }
    for (const element of observed) {
      if (root.contains(element)) continue;
      resize.unobserve(element);
      observed.delete(element);
    }
    // A press on the still picture lands on the seat as it was, so a trial size must not move its lanes.
    const updates = Array.from(lanes, ([lane, { card, trigger }]) =>
      [lane, lane.closest(`[${HELD_SEAT}]`) ? undefined : recordLaneInset(lane, trigger, card, cards, scrollports)] as const);
    for (const [lane, inset] of updates) {
      if (inset === undefined) continue;
      if (lane.style.getPropertyValue("--status-measured-bottom") === (inset ?? "")) continue;
      if (inset === null) {
        lane.style.removeProperty("--status-measured-bottom");
        // The lane may have its room back while no card or pill changes size: look once more.
        invalidate();
      } else lane.style.setProperty("--status-measured-bottom", inset);
    }
  }
  function invalidate() {
    if (!frame) frame = requestAnimationFrame(layout);
  }
  const resize = new ResizeObserver(invalidate);
  resize.observe(root);
  const mutations = new MutationObserver((records) => {
    if (records.some(({ target, type, attributeName }) => type === "childList" || attributeName === HELD_SEAT || (target instanceof Element && target.matches(
      `${CARD}, [data-battlefield-row], [data-play-surface], [data-seat-fit-probe], [data-group-visual]`,
    )))) invalidate();
  });
  mutations.observe(root, { subtree: true, childList: true, attributes: true, attributeFilter: ["style", "data-tap-angle", HELD_SEAT] });
  root.addEventListener("scroll", invalidate, { capture: true, passive: true });
  return { lanes, invalidate, resize, dispose() {
    cancelAnimationFrame(frame);
    resize.disconnect();
    mutations.disconnect();
    root.removeEventListener("scroll", invalidate, true);
  } };
}

const boards = new WeakMap<Element, StatusLaneBoard>();

export function watchStatusLane(lane: HTMLElement) {
  const card = lane.closest<HTMLElement>(CARD);
  const trigger = lane.querySelector<HTMLButtonElement>("button");
  const root = card?.closest("[data-game-board-column]") ?? card?.closest("[data-battlefield-row]");
  if (!card || !trigger || !root) return;
  let board = boards.get(root);
  if (!board) {
    board = statusLaneBoard(root);
    boards.set(root, board);
  }
  const active = board;
  active.lanes.set(lane, { card, trigger });
  active.resize.observe(trigger);
  active.invalidate();
  return () => {
    active.resize.unobserve(trigger);
    active.lanes.delete(lane);
    if (!active.lanes.size) {
      active.dispose();
      boards.delete(root);
    }
  };
}
