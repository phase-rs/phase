import { Component, type ReactNode } from "react";

/**
 * Keeps an interface style optional: if one of its chunks can't load, or its
 * decoration throws, the default look's content (or nothing) stands in.
 */
export class StyleBoundary extends Component<{ fallback: ReactNode; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(error: Error) {
    console.error("[uiStyle] a style layer failed", error);
  }

  render() {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}
