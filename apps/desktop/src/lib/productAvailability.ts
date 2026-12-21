/**
 * Launch-facing product availability switches.
 *
 * Keep dormant implementations wired behind named switches so unfinished
 * commercial surfaces can be enabled deliberately without deleting their
 * tested integration code or scattering anonymous booleans through the UI.
 */
export const PRODUCT_AVAILABILITY = {
  cloudAccountUi: false,
  routinesUi: false,
  /** Refresh the model catalog from api.glasswork.app. Off for the BYOK
   *  launch, which uses the bundled catalog only (PRIV-05, 2026-10-25). */
  liveModelCatalog: false,
} as const;
