/**
 * Keydown events made while the Help sheet was open. A prompt under the sheet
 * ignores them, so one Escape closes Help and nothing beneath it. The sheet
 * records them in window capture, before any listener can close it, and claims
 * nothing: whatever paints above it answers Escape as before.
 */
export const pressesOverHelp = new WeakSet<KeyboardEvent>();
