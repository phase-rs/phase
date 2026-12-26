import { create } from "zustand";

const NOTIFICATION_DURATION_MS = 5000;

export interface AppNotificationAnchor {
  x: number;
  y: number;
  placement: "above" | "below";
}

export interface AppNotification {
  title: string;
  description: string;
  /** Keep a recovery instruction until it is dismissed or cleared by its owner. */
  persistent?: boolean;
  /** Viewport point for a notification attached to a rendered game object. */
  anchor?: AppNotificationAnchor;
}

interface AppNotificationState {
  notification: AppNotification | null;
  /** A persistent notice waiting behind a transient toast. */
  suspendedNotification: AppNotification | null;
  expiresAt: number;
  showNotification: (notification: AppNotification) => void;
  clearNotification: (expected?: AppNotification) => void;
}

export const useAppNotificationStore = create<AppNotificationState>((set) => ({
  notification: null,
  suspendedNotification: null,
  expiresAt: 0,
  showNotification: (notification) => set((state) => {
    const persistent = state.notification?.persistent ? state.notification : state.suspendedNotification;
    return {
      notification,
      suspendedNotification: notification.persistent ? null : persistent,
      expiresAt: notification.persistent ? 0 : Date.now() + NOTIFICATION_DURATION_MS,
    };
  }),
  clearNotification: (expected) => set((state) => {
    if (!expected) return { notification: null, suspendedNotification: null, expiresAt: 0 };
    if (expected === state.notification) {
      return { notification: state.suspendedNotification, suspendedNotification: null, expiresAt: 0 };
    }
    if (expected === state.suspendedNotification) return { suspendedNotification: null };
    return state;
  }),
}));
