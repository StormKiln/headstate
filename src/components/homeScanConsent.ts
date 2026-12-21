/**
 * The consent the macOS protected-folder opt-in asks for. The version mirrors
 * `PROTECTED_CONSENT_VERSION` in `src-tauri/src/disk_inventory/home/model.rs`;
 * a guard in `invariants.rs` keeps the two equal and keeps the sentence here
 * while the opt-in is open. Bump the version whenever the sentence changes:
 * older consent is void.
 */
export const PROTECTED_CONSENT_VERSION = 2;

export const PROTECTED_CONSENT_SENTENCE =
  "macOS may ask for permission up to three times, once each for Desktop, Documents and Downloads; the scan pauses until you answer each one.";
