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
  /** Keep a recovery instruction visible until its owner clears it. */
  persistent?: boolean;
  /** Viewport point for a notification attached to a rendered game object. */
  anchor?: AppNotificationAnchor;
}

interface AppNotificationState {
  notification: AppNotification | null;
  expiresAt: number;
  showNotification: (notification: AppNotification) => void;
  clearNotification: (expected?: AppNotification) => void;
}

export const useAppNotificationStore = create<AppNotificationState>((set) => ({
  notification: null,
  expiresAt: 0,
  showNotification: (notification) =>
    set((state) => state.notification?.persistent && !notification.persistent
      ? state : { notification, expiresAt: Date.now() + NOTIFICATION_DURATION_MS }),
  clearNotification: (expected) => set((state) => expected && state.notification !== expected
    ? state : { notification: null, expiresAt: 0 }),
}));
