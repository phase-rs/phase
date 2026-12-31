import type { Draft27CompatibilityError } from "./draft-compatibility";

/**
 * The recovery layer, not a rendered string, owns whether another explicit
 * reconnect attempt is meaningful.  This keeps terminal capability revocation
 * and an offline host from sharing a misleading "Retry" affordance.
 */
export type DraftGuestRecoveryFailure =
  | { kind: "retryable"; message: string }
  | { kind: "incompatible"; message: string; code?: Draft27CompatibilityError["code"] }
  | { kind: "invalid"; message: string };

export class DraftReconnectRejected extends Error {
  constructor(readonly failure: DraftGuestRecoveryFailure) {
    super(failure.message);
  }
}
