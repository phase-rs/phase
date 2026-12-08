/// <reference types="vite/client" />
/// <reference types="vite-plugin-pwa/client" />

declare const __APP_VERSION__: string;
declare const __BUILD_HASH__: string;
declare const __ENGINE_FINGERPRINT__: string | undefined;
declare const __ENGINE_WASM_URL__: string | undefined;
declare const __OFFICIAL_MULTIPLAYER_SERVER_URL__: string;
declare const __DEFAULT_MULTIPLAYER_SERVER_URL__: string;
declare const __TURN_CREDENTIALS_URL__: string;

/**
 * Per-deployment configuration, set by `/config.js` before the app bundle runs.
 *
 * Everything here is optional and untrusted: the file is written by whoever
 * deployed the bundle (the helm chart renders it from values), so readers
 * validate rather than assume. In official builds the file is an empty
 * placeholder and the build-time defines are used unchanged.
 */
interface PhaseRuntimeConfig {
  /** `ws://`/`wss://` address new profiles default to. Ignored if malformed. */
  multiplayerServerUrl?: string;
  /**
   * `http://`/`https://` site a release web build's "Try Preview" badge opens.
   * Ignored if malformed. The desktop shell always opens the build-time site.
   */
  previewSiteUrl?: string;
  /**
   * Supabase project for cloud sync: its `http://`/`https://` URL and public
   * anon key. Used only as a pair, so a deployment can point sign-in at a
   * project whose OAuth redirect allow-list includes its own origin. Ignored
   * unless both are present and the URL is well-formed.
   */
  supabaseUrl?: string;
  supabaseAnonKey?: string;
}

interface Window {
  __PHASE_CONFIG__?: PhaseRuntimeConfig;
}

declare const __CARD_DATA_URL__: string;
declare const __CARD_DATA_LOCALE_URL_TEMPLATE__: string;
declare const __SCRYFALL_IMAGES_LOCALE_URL_TEMPLATE__: string;
declare const __SCRYFALL_IMAGES_LOCALE_SHARD_URL_TEMPLATE__: string;
declare const __SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__: number;
declare const __SCRYFALL_IMAGES_LOCALE_SHARD_LOCALES__: readonly string[];
declare const __SCRYFALL_PRINTINGS_SHARD_URL_TEMPLATE__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__: number;
// Manifest-driven data file URLs. Keep this block in sync with data-files.json.
declare const __CARD_DATA_META_URL__: string;
declare const __CARD_DATA_DE_URL__: string;
declare const __CARD_DATA_ES_URL__: string;
declare const __CARD_DATA_FR_URL__: string;
declare const __CARD_DATA_IT_URL__: string;
declare const __CARD_DATA_JA_URL__: string;
declare const __CARD_DATA_PT_URL__: string;
declare const __CARD_DATA_ZH_URL__: string;
declare const __CARD_NAMES_URL__: string;
declare const __CHANGELOG_URL__: string;
declare const __CHANGELOG_META_URL__: string;
declare const __COMBO_TABLE_URL__: string;
declare const __COVERAGE_DATA_URL__: string;
declare const __COVERAGE_SUMMARY_URL__: string;
declare const __DECKS_URL__: string;
declare const __DRAFT_POOLS_URL__: string;
declare const __SCRYFALL_DATA_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_0_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_1_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_2_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_3_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_4_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_5_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_6_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_7_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_8_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_9_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_A_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_B_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_C_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_D_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_E_URL__: string;
declare const __SCRYFALL_IMAGES_V2_DE_SHARD_F_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_0_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_1_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_2_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_3_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_4_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_5_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_6_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_7_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_8_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_9_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_A_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_B_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_C_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_D_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_E_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ES_SHARD_F_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_0_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_1_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_2_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_3_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_4_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_5_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_6_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_7_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_8_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_9_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_A_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_B_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_C_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_D_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_E_URL__: string;
declare const __SCRYFALL_IMAGES_V2_FR_SHARD_F_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_0_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_1_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_2_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_3_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_4_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_5_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_6_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_7_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_8_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_9_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_A_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_B_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_C_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_D_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_E_URL__: string;
declare const __SCRYFALL_IMAGES_V2_IT_SHARD_F_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_0_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_1_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_2_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_3_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_4_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_5_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_6_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_7_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_8_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_9_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_A_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_B_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_C_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_D_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_E_URL__: string;
declare const __SCRYFALL_IMAGES_V2_JA_SHARD_F_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_0_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_1_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_2_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_3_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_4_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_5_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_6_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_7_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_8_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_9_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_A_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_B_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_C_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_D_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_E_URL__: string;
declare const __SCRYFALL_IMAGES_V2_PT_SHARD_F_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_0_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_1_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_2_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_3_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_4_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_5_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_6_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_7_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_8_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_9_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_A_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_B_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_C_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_D_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_E_URL__: string;
declare const __SCRYFALL_IMAGES_V2_ZH_SHARD_F_URL__: string;
declare const __SCRYFALL_TOKEN_IMAGES_URL__: string;
declare const __SCRYFALL_PRINTINGS_URL__: string;
declare const __SCRYFALL_PRINTINGS_SINGLETONS_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_0_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_1_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_2_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_3_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_4_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_5_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_6_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_7_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_8_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_9_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_A_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_B_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_C_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_D_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_E_URL__: string;
declare const __SCRYFALL_PRINTINGS_SHARD_F_URL__: string;
declare const __SCRYFALL_SETS_URL__: string;
declare const __SEMANTIC_AUDIT_URL__: string;
declare const __SET_LIST_URL__: string;
// End manifest-driven data file URLs.
declare const __STATUS_URL__: string;
declare const __GIT_REPO_URL__: string;
declare const __PREVIEW_SITE_URL__: string;
declare const __RELEASE_SITE_URL__: string;
declare const __IS_RELEASE_BUILD__: boolean;
declare const __IS_PREVIEW_BUILD__: boolean;
declare const __SUPABASE_URL__: string;
declare const __SUPABASE_ANON_KEY__: string;
declare const __TELEMETRY_URL__: string;

// Fontsource packages ship only side-effect CSS (no type declarations); Vite
// resolves the import at build time, but tsc needs an ambient module.
declare module "@fontsource-variable/*";
