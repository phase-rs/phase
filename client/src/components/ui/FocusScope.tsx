import {
  createContext,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type RefObject,
} from "react";
import {
  isFocusTargetAvailable,
  tabbableElements,
  type FocusTarget,
} from "./focusTarget";

type LayerId = symbol;
type ScopeId = symbol;
type FocusCandidate = () => FocusTarget | null;

function tryFocusTarget(
  target: FocusTarget | null | undefined,
  options?: FocusOptions,
): boolean {
  if (!isFocusTargetAvailable(target)) return false;
  try {
    target.focus(options);
  } catch {
    return false;
  }
  return document.activeElement === target;
}

interface ScopeLayer {
  kind: "scope";
  id: LayerId;
  scopeId: ScopeId;
  parentScopeId: ScopeId | null;
  depth: number;
  sequence: number;
  container: HTMLElement;
  owner: HTMLElement;
  restoreCandidates: FocusCandidate[];
  onEscape: () => void;
}

interface PortalBranchLayer {
  kind: "portal-branch";
  id: LayerId;
  parentScopeId: ScopeId;
  depth: number;
  sequence: number;
  container: HTMLElement;
  owner: HTMLElement;
  anchor: HTMLElement | null;
  onDismiss: () => void;
}

type FocusLayer = ScopeLayer | PortalBranchLayer;

interface ScopeRegistration {
  scopeId: ScopeId;
  parentScopeId: ScopeId | null;
  depth: number;
  container: HTMLElement;
  owner: HTMLElement;
  resolveReturnFocusTarget: FocusCandidate;
  onEscape: () => void;
}

interface PortalBranchRegistration {
  parentScopeId: ScopeId;
  depth: number;
  container: HTMLElement;
  owner: HTMLElement;
  anchor: HTMLElement | null;
  onDismiss: () => void;
}

interface FocusScopeManager {
  registerScope: (registration: ScopeRegistration) => () => void;
  registerPortalBranch: (registration: PortalBranchRegistration) => () => void;
  handleKeyDown: (event: ReactKeyboardEvent<HTMLElement>) => void;
  focusInitial: (
    scopeId: ScopeId,
    target: HTMLElement | null,
    options?: FocusOptions,
  ) => void;
  flushRestoration: () => void;
  containsNode: (node: Node) => boolean;
}

const registeredManagers = new Set<FocusScopeManager>();

// Lets the global shortcut hook ask whether a DOM node belongs to an active
// scope or one of its portaled branches (e.g. a MenuSelect popup appended to
// document.body, outside any enclosing [role=dialog] markup).
// eslint-disable-next-line react-refresh/only-export-components
export function isInFocusScope(node: Node | null): boolean {
  if (!node) return false;
  for (const manager of registeredManagers) {
    if (manager.containsNode(node)) return true;
  }
  return false;
}

/** A retiring board surface must leave handback to any prompt that has claimed focus. */
// eslint-disable-next-line react-refresh/only-export-components
export function canRestoreBoardFocus(): boolean {
  return document.activeElement === document.body && registeredManagers.size === 0;
}

function activeElement(): FocusTarget | null {
  const focused = document.activeElement;
  return focused instanceof HTMLElement || focused instanceof SVGElement
    ? focused
    : null;
}

function createFocusScopeManager(): FocusScopeManager {
  let layers: FocusLayer[] = [];
  let sequence = 0;
  const recoveryCleanups = new Map<LayerId, () => void>();
  // Layout cleanup records ownership before portal nodes disappear. Passive
  // cleanup restores afterward so React's commit-time focus preservation
  // cannot pull focus back into an exiting Framer Motion element.
  let pendingRestorations: Array<{
    depth: number;
    sequence: number;
    candidates: FocusCandidate[];
    fallback: HTMLElement | null;
    ownedRoots: HTMLElement[];
    parentScopeId: ScopeId | null;
  }> = [];

  const connectedLayers = () => {
    layers = layers.filter(
      (layer) => layer.container.isConnected && layer.owner.isConnected,
    );
    return layers;
  };

  const scopeLayer = (scopeId: ScopeId) =>
    layers.find(
      (layer): layer is ScopeLayer =>
        layer.kind === "scope" && layer.scopeId === scopeId,
    );

  const hasRegisteredAncestorChain = (layer: FocusLayer) => {
    const visited = new Set<ScopeId>();
    let parentScopeId = layer.parentScopeId;
    while (parentScopeId) {
      if (visited.has(parentScopeId)) return false;
      visited.add(parentScopeId);
      const parent = scopeLayer(parentScopeId);
      if (!parent?.container.isConnected || !parent.owner.isConnected) {
        return false;
      }
      parentScopeId = parent.parentScopeId;
    }
    return true;
  };

  // An exiting portaled child may outlive its parent in the DOM. Keep its
  // registration for a canceled exit, but do not let an orphan own keys/focus.
  const activeLayers = () =>
    connectedLayers().filter(hasRegisteredAncestorChain);

  const isDescendantOfScope = (layer: FocusLayer, scopeId: ScopeId) => {
    let parentScopeId = layer.parentScopeId;
    while (parentScopeId) {
      if (parentScopeId === scopeId) return true;
      parentScopeId = scopeLayer(parentScopeId)?.parentScopeId ?? null;
    }
    return false;
  };

  const layerContainsTarget = (
    layer: FocusLayer,
    target: FocusTarget | null,
  ) => {
    if (!target) return false;
    if (layer.owner.contains(target)) return true;
    if (layer.kind !== "scope") return false;
    return layers.some(
      (candidate) =>
        candidate.id !== layer.id &&
        isDescendantOfScope(candidate, layer.scopeId) &&
        candidate.owner.contains(target),
    );
  };

  const layerOwnsFocus = (layer: FocusLayer, focused: FocusTarget | null) =>
    focused === document.body || layerContainsTarget(layer, focused);

  const unregister = (layer: FocusLayer) => {
    recoveryCleanups.get(layer.id)?.();
    recoveryCleanups.delete(layer.id);
    const focused = activeElement();
    const shouldRestore = layerOwnsFocus(layer, focused);
    const ownedRoots = [
      layer.owner,
      ...(layer.kind === "scope"
        ? layers
            .filter((candidate) => isDescendantOfScope(candidate, layer.scopeId))
            .map((candidate) => candidate.owner)
        : []),
    ];
    const parent = layer.parentScopeId
      ? scopeLayer(layer.parentScopeId)
      : null;
    layers = layers.filter((candidate) => candidate.id !== layer.id);
    if (layers.length === 0) registeredManagers.delete(manager);

    const candidates =
      layer.kind === "scope"
        ? layer.restoreCandidates
        : [() => layer.anchor];
    if (shouldRestore) {
      pendingRestorations.push({
        depth: layer.depth,
        sequence: layer.sequence,
        candidates,
        fallback: parent?.container ?? null,
        ownedRoots,
        parentScopeId: parent?.scopeId ?? null,
      });
    }
  };

  const watchFocusedDescendant = (layer: FocusLayer) => {
    let lastFocused = layer.owner.contains(activeElement())
      ? activeElement()
      : null;
    const rememberFocus = (event: FocusEvent) => {
      const target = event.target;
      if (
        (target instanceof HTMLElement || target instanceof SVGElement) &&
        topLayerFrom(
          activeLayers().filter((candidate) =>
            candidate.owner.contains(target),
          ),
        ) === layer
      ) {
        lastFocused = target;
      }
    };
    const observer = new MutationObserver((records) => {
      const removed = lastFocused;
      if (
        !removed ||
        !records.some((record) =>
          Array.from(record.removedNodes).some(
            (node) => node === removed || node.contains(removed),
          ),
        )
      ) {
        return;
      }
      const focused = activeElement();
      if (focused && focused !== document.body) {
        // A keyed React reorder reports a removal even when the same focused
        // node is reinserted and remains active. No new focusin fires for that
        // move, so retain the deepest layer's memory for a later true removal.
        lastFocused =
          topLayerFrom(
            activeLayers().filter((candidate) =>
              candidate.owner.contains(focused),
            ),
          ) === layer
            ? focused
            : null;
        return;
      }
      lastFocused = null;

      const active = activeLayers();
      if (!active.includes(layer)) return;
      const top = topLayerFrom(active);
      if (top) focusLayerFallback(top);
    });
    layer.owner.addEventListener("focusin", rememberFocus);
    observer.observe(layer.owner, { childList: true, subtree: true });
    recoveryCleanups.set(layer.id, () => {
      layer.owner.removeEventListener("focusin", rememberFocus);
      observer.disconnect();
    });
  };

  const registerLayer = (layer: FocusLayer) => {
    layers.push(layer);
    registeredManagers.add(manager);
    watchFocusedDescendant(layer);
    return () => unregister(layer);
  };

  const restorationForFocus = (
    focused: FocusTarget | null,
    preferredParentScopeId: ScopeId | null = null,
  ) => {
    const ordered = [...pendingRestorations]
      .sort(
        (left, right) =>
          left.depth - right.depth || left.sequence - right.sequence,
      );
    if (focused === null || focused === document.body) {
      return (
        (preferredParentScopeId
          ? ordered.find(
              (restoration) =>
                restoration.parentScopeId === preferredParentScopeId,
            )
          : null) ??
        ordered[0] ??
        null
      );
    }
    return (
      ordered.find((restoration) =>
        restoration.ownedRoots.some((owner) => owner.contains(focused)),
      ) ?? null
    );
  };

  const registerScope = (registration: ScopeRegistration) => {
    const { resolveReturnFocusTarget, ...layerRegistration } = registration;
    const focused = activeElement();
    // Preserve the original return path when StrictMode or a same-commit
    // successor scope registers before passive restoration can run.
    const inheritedCandidates =
      restorationForFocus(focused, registration.parentScopeId)?.candidates ??
      [];
    const layer: ScopeLayer = {
      kind: "scope",
      id: Symbol("focus-scope-layer"),
      ...layerRegistration,
      sequence: sequence++,
      restoreCandidates: [
        ...inheritedCandidates,
        resolveReturnFocusTarget,
        () => focused,
      ],
    };
    return registerLayer(layer);
  };

  const registerPortalBranch = (registration: PortalBranchRegistration) => {
    const layer: PortalBranchLayer = {
      kind: "portal-branch",
      id: Symbol("focus-portal-branch"),
      ...registration,
      sequence: sequence++,
    };
    return registerLayer(layer);
  };

  const topLayerFrom = (candidates: FocusLayer[]) =>
    candidates.reduce<FocusLayer | null>((top, candidate) => {
      if (!top || candidate.depth > top.depth) return candidate;
      if (candidate.depth === top.depth && candidate.sequence > top.sequence) {
        return candidate;
      }
      return top;
    }, null);

  const topLayer = () => topLayerFrom(activeLayers());

  const focusLayerFallback = (layer: FocusLayer) => {
    for (const candidate of tabbableElements(layer.container)) {
      if (tryFocusTarget(candidate)) return true;
    }
    return tryFocusTarget(layer.container);
  };

  const focusWithin = (
    event: ReactKeyboardEvent<HTMLElement>,
    container: HTMLElement,
  ) => {
    const tabbable = tabbableElements(container);
    event.preventDefault();
    if (tabbable.length === 0) {
      container.focus();
      return;
    }

    const currentIndex = tabbable.findIndex(
      (element) => element === document.activeElement,
    );
    const nextIndex =
      currentIndex === -1
        ? event.shiftKey
          ? tabbable.length - 1
          : 0
        : (currentIndex + (event.shiftKey ? -1 : 1) + tabbable.length) %
          tabbable.length;
    tabbable[nextIndex].focus();
  };

  const focusAdjacentToAnchor = (
    container: HTMLElement,
    anchor: HTMLElement | null,
    backwards: boolean,
  ) => {
    const tabbable = tabbableElements(container);
    if (tabbable.length === 0) {
      container.focus();
      return;
    }

    const anchorIndex = anchor ? tabbable.indexOf(anchor) : -1;
    const nextIndex =
      anchorIndex === -1
        ? backwards
          ? tabbable.length - 1
          : 0
        : (anchorIndex + (backwards ? -1 : 1) + tabbable.length) %
          tabbable.length;
    tabbable[nextIndex].focus();
  };

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
    const target = event.target;
    const active = activeLayers();
    if (
      !(target instanceof Node) ||
      !active.some((layer) => layer.owner.contains(target))
    ) {
      return;
    }
    const top = topLayerFrom(active);
    if (!top) return;

    // A modal owns keyboard events from every descendant, not only the keys
    // used by focus management. Keep game-level shortcuts from seeing keys
    // handled by controls inside the modal. This does not cancel native
    // behavior, so typing and button activation continue to work.
    event.stopPropagation();
    if (event.defaultPrevented) return;

    if (event.key === "Escape") {
      if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
        return;
      }
      event.preventDefault();
      if (top.kind === "portal-branch") top.onDismiss();
      else top.onEscape();
      return;
    }
    if (event.key !== "Tab") return;

    if (top.kind === "portal-branch") {
      event.preventDefault();
      const parent = scopeLayer(top.parentScopeId);
      // A popup is logically adjacent to its trigger even though its portal is
      // appended after the app root. Advance from that anchor, then dismiss.
      if (parent) {
        focusAdjacentToAnchor(parent.container, top.anchor, event.shiftKey);
      }
      top.onDismiss();
      return;
    }
    focusWithin(event, top.container);
  };

  const focusInitial = (
    scopeId: ScopeId,
    target: HTMLElement | null,
    options?: FocusOptions,
  ) => {
    const top = topLayer();
    if (
      top?.kind === "scope" &&
      top.scopeId === scopeId
    ) {
      if (!tryFocusTarget(target, options)) {
        tryFocusTarget(top.container, options);
      }
    }
  };

  const flushRestoration = () => {
    if (pendingRestorations.length === 0) return;
    const top = topLayer();
    const restoration = restorationForFocus(
      activeElement(),
      top?.kind === "scope" ? top.scopeId : null,
    );
    pendingRestorations = [];
    if (!restoration) return;

    const topIsResumedParent =
      top?.kind === "scope" &&
      restoration.parentScopeId === top.scopeId;
    const attempted = new Set<FocusTarget>();
    const focusCandidates = (requiredOwner: FocusLayer | null) => {
      for (const resolveCandidate of restoration.candidates) {
        let candidate: FocusTarget | null;
        try {
          candidate = resolveCandidate();
        } catch {
          continue;
        }
        if (!candidate || attempted.has(candidate)) continue;
        attempted.add(candidate);
        if (requiredOwner && !layerContainsTarget(requiredOwner, candidate)) {
          continue;
        }
        if (tryFocusTarget(candidate)) return true;
      }
      return false;
    };

    // Any surviving layer remains the focus authority. Candidates and stored
    // fallbacks may be stale, so never let either move focus outside that top
    // layer while it is active.
    if (top) {
      if (focusCandidates(top)) return;
      if (
        topIsResumedParent &&
        layerContainsTarget(top, restoration.fallback) &&
        tryFocusTarget(restoration.fallback)
      ) {
        return;
      }
      focusLayerFallback(top);
      return;
    }

    focusCandidates(null);
  };

  const manager: FocusScopeManager = {
    registerScope,
    registerPortalBranch,
    handleKeyDown,
    focusInitial,
    flushRestoration,
    containsNode: (node) =>
      activeLayers().some(
        (layer) => layer.owner.contains(node) || layer.container.contains(node),
      ),
  };
  return manager;
}

interface FocusScopeContextValue {
  manager: FocusScopeManager;
  scopeId: ScopeId;
  depth: number;
}

const FocusScopeContext = createContext<FocusScopeContextValue | null>(null);

interface FocusScopeRenderProps {
  onKeyDown: (event: ReactKeyboardEvent<HTMLElement>) => void;
}

interface FocusScopeProps {
  active: boolean;
  containerRef: RefObject<HTMLElement | null>;
  ownerRef?: RefObject<HTMLElement | null>;
  initialFocusRef?: RefObject<HTMLElement | null>;
  /**
   * Set for a surface that slides in from off screen: the first focus lands
   * while it is still outside the viewport, and the browser would otherwise
   * scroll a clipping ancestor to reach it, leaving the surface misplaced.
   */
  preventInitialScroll?: boolean;
  /** Stable destination used when pointer activation does not move focus. */
  returnFocusRef?: RefObject<FocusTarget | null>;
  onEscape: () => void;
  children: (props: FocusScopeRenderProps) => ReactNode;
}

/**
 * Renderless keyboard/focus authority for a modal surface. Nested scopes share
 * one manager, so only the deepest active dialog owns keyboard events, Tab, and
 * Escape even when React portals place its DOM outside the parent panel.
 */
export function FocusScope({
  active,
  containerRef,
  ownerRef = containerRef,
  initialFocusRef,
  preventInitialScroll,
  returnFocusRef,
  onEscape,
  children,
}: FocusScopeProps) {
  const parent = useContext(FocusScopeContext);
  const ownedManagerRef = useRef<FocusScopeManager | null>(null);
  if (ownedManagerRef.current === null) {
    ownedManagerRef.current = createFocusScopeManager();
  }
  const manager = parent?.manager ?? ownedManagerRef.current;
  const scopeId = useRef<ScopeId>(Symbol("focus-scope")).current;
  const depth = (parent?.depth ?? -1) + 1;
  const onEscapeRef = useRef(onEscape);
  onEscapeRef.current = onEscape;
  const returnFocusRefRef = useRef(returnFocusRef);
  returnFocusRefRef.current = returnFocusRef;

  useLayoutEffect(() => {
    if (!active) return;
    const container = containerRef.current;
    const owner = ownerRef.current;
    if (!container || !owner) return;
    return manager.registerScope({
      scopeId,
      parentScopeId: parent?.scopeId ?? null,
      depth,
      container,
      owner,
      resolveReturnFocusTarget: () =>
        returnFocusRefRef.current?.current ?? null,
      onEscape: () => onEscapeRef.current(),
    });
  }, [
    active,
    containerRef,
    depth,
    manager,
    ownerRef,
    parent?.scopeId,
    scopeId,
  ]);

  useEffect(() => {
    if (!active) return;
    const frame = requestAnimationFrame(() => {
      manager.focusInitial(
        scopeId,
        initialFocusRef?.current ?? containerRef.current,
        { preventScroll: preventInitialScroll },
      );
    });
    return () => {
      cancelAnimationFrame(frame);
      manager.flushRestoration();
    };
  }, [
    active,
    containerRef,
    initialFocusRef,
    manager,
    preventInitialScroll,
    scopeId,
  ]);

  const context = useMemo(
    () => ({ manager, scopeId, depth }),
    [depth, manager, scopeId],
  );

  return (
    <FocusScopeContext.Provider value={context}>
      {children({ onKeyDown: manager.handleKeyDown })}
    </FocusScopeContext.Provider>
  );
}

interface UseFocusScopePortalBranchOptions {
  active: boolean;
  containerRef: RefObject<HTMLElement | null>;
  ownerRef?: RefObject<HTMLElement | null>;
  anchorRef: RefObject<HTMLElement | null>;
  onDismiss: () => void;
}

/** Registers a portaled popup at its trigger's logical position in a scope. */
// This hook must share the component's private context so a branch registers
// with the exact manager that owns its nearest scope.
// eslint-disable-next-line react-refresh/only-export-components
export function useFocusScopePortalBranch({
  active,
  containerRef,
  ownerRef = containerRef,
  anchorRef,
  onDismiss,
}: UseFocusScopePortalBranchOptions) {
  const scope = useContext(FocusScopeContext);
  const onDismissRef = useRef(onDismiss);
  onDismissRef.current = onDismiss;

  useLayoutEffect(() => {
    if (!active || !scope) return;
    const container = containerRef.current;
    const owner = ownerRef.current;
    if (!container || !owner) return;
    return scope.manager.registerPortalBranch({
      parentScopeId: scope.scopeId,
      depth: scope.depth + 1,
      container,
      owner,
      anchor: anchorRef.current,
      onDismiss: () => onDismissRef.current(),
    });
  }, [active, anchorRef, containerRef, ownerRef, scope]);

  useEffect(() => {
    if (!active || !scope) return;
    return () => scope.manager.flushRestoration();
  }, [active, scope]);
}
