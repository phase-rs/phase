import { useEffect } from "react";
import { matchPath, useLocation } from "react-router";
import { abandonRecoveredDraftPod, renewRecoveredDraftPodHandoff } from "../stores/multiplayerDraftStore";

/** Observe navigation even while the lazy pod page is suspended. */
export function DraftPodHandoffRoute() {
  const location = useLocation();
  useEffect(() => {
    if (matchPath("/draft-pod", location.pathname)) {
      renewRecoveredDraftPodHandoff();
    } else {
      abandonRecoveredDraftPod();
    }
  }, [location]);
  return null;
}
