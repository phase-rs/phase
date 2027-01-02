//! The engine-owned model catalog.
//!
//! The settings UI renders exactly what this publishes — vendor list, default
//! endpoint, suggested models — so the display layer never carries a hardcoded
//! list of its own. The catalog is deliberately a *convenience*, not a gate:
//! [`LlmEndpointConfig::model`](crate::provider::LlmEndpointConfig::model) is
//! free text, so a model released after this build ships is reachable by typing
//! its id. Nothing in request building consults this table.

use serde::Serialize;

use crate::provider::{DecisionContext, LlmProvider, WireProtocol};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOption {
    /// The exact id sent as the request's `model` field.
    pub id: &'static str,
    /// Short human label for the dropdown row.
    pub label: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalogEntry {
    pub provider: LlmProvider,
    /// Stable label, matching `LlmProvider::label`, for round-tripping a
    /// selection through persisted settings.
    pub value: &'static str,
    pub display_name: &'static str,
    pub default_base_url: Option<&'static str>,
    pub default_model: &'static str,
    /// Omitted for protocols that cannot carry an output token limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_max_output_tokens: Option<u32>,
    pub requires_api_key: bool,
    /// Where a player goes to create a key. Rendered as a link beside the key
    /// field; empty for the generic compatible endpoint, which has no vendor.
    pub api_key_url: &'static str,
    pub models: &'static [ModelOption],
    /// Every [`DecisionContext`] the engine honours for this provider. The
    /// settings UI offers the message-thread setting exactly where this lists
    /// it, rather than keeping its own list of protocols.
    pub decision_contexts: &'static [DecisionContext],
}

const OPENAI_MODELS: &[ModelOption] = &[
    ModelOption {
        id: "gpt-5",
        label: "GPT-5",
    },
    ModelOption {
        id: "gpt-5-mini",
        label: "GPT-5 mini",
    },
    ModelOption {
        id: "gpt-5-nano",
        label: "GPT-5 nano",
    },
    ModelOption {
        id: "gpt-4.1",
        label: "GPT-4.1",
    },
    ModelOption {
        id: "gpt-4.1-mini",
        label: "GPT-4.1 mini",
    },
    ModelOption {
        id: "gpt-4o",
        label: "GPT-4o",
    },
    ModelOption {
        id: "o4-mini",
        label: "o4-mini (reasoning)",
    },
    ModelOption {
        id: "o3",
        label: "o3 (reasoning)",
    },
];

const ANTHROPIC_MODELS: &[ModelOption] = &[
    ModelOption {
        id: "claude-opus-5",
        label: "Claude Opus 5",
    },
    ModelOption {
        id: "claude-sonnet-5",
        label: "Claude Sonnet 5",
    },
    ModelOption {
        id: "claude-fable-5-1",
        label: "Claude Fable 5.1",
    },
    ModelOption {
        id: "claude-haiku-4-5-20251001",
        label: "Claude Haiku 4.5",
    },
];

// Google publishes rolling `-latest` aliases alongside pinned ids, and the
// pinned ids are retired as the line moves on (`gemini-2.0-flash` is already
// gone from live accounts). The aliases lead the list because they are the only
// entries that cannot rot; the pinned ids follow for anyone who needs to hold a
// model steady. Access varies by account, so this is a shortlist, not a claim
// about availability — the free-text field reaches anything `ListModels`
// reports, including the preview and 3.x lines.
const GEMINI_MODELS: &[ModelOption] = &[
    ModelOption {
        id: "gemini-flash-latest",
        label: "Gemini Flash (latest)",
    },
    ModelOption {
        id: "gemini-flash-lite-latest",
        label: "Gemini Flash-Lite (latest)",
    },
    ModelOption {
        id: "gemini-pro-latest",
        label: "Gemini Pro (latest)",
    },
    ModelOption {
        id: "gemini-2.5-pro",
        label: "Gemini 2.5 Pro",
    },
    ModelOption {
        id: "gemini-2.5-flash",
        label: "Gemini 2.5 Flash",
    },
    ModelOption {
        id: "gemini-2.5-flash-lite",
        label: "Gemini 2.5 Flash-Lite",
    },
];

// DeepSeek renamed its line: the current Models & Pricing page names
// `deepseek-flash` and `deepseek-v4-pro`. The previous `deepseek-chat` /
// `deepseek-reasoner` ids are gone from the catalog rather than kept as dead
// rows -- a listed id that 404s is worse than an absent one, because the player
// has no reason to doubt it. Anything not listed remains reachable through the
// free-text field.
const DEEPSEEK_MODELS: &[ModelOption] = &[
    ModelOption {
        id: "deepseek-flash",
        label: "DeepSeek Flash",
    },
    ModelOption {
        id: "deepseek-v4-pro",
        label: "DeepSeek V4 Pro",
    },
];

// OpenRouter model ids are `vendor/model`. `openrouter/auto` is OpenRouter's own
// router and cannot rot as vendors retire models, so it leads and is the
// default; the vendor-prefixed ids are a shortlist. Anything else OpenRouter
// serves is reachable through the free-text field.
const OPENROUTER_MODELS: &[ModelOption] = &[
    ModelOption {
        id: "openrouter/auto",
        label: "OpenRouter Auto",
    },
    ModelOption {
        id: "openai/gpt-5",
        label: "OpenAI GPT-5",
    },
    ModelOption {
        id: "anthropic/claude-sonnet-4.5",
        label: "Anthropic Claude Sonnet 4.5",
    },
    ModelOption {
        id: "google/gemini-2.5-pro",
        label: "Google Gemini 2.5 Pro",
    },
    ModelOption {
        id: "deepseek/deepseek-chat",
        label: "DeepSeek Chat",
    },
];

// Opper model ids are bare pool names: a pool is every vendor serving that
// model, and Opper picks the route per request. `provider/model` pins one
// route. The ids are a shortlist; other ids Opper serves through its Chat
// Completions endpoint are reachable through the free-text field.
const OPPER_MODELS: &[ModelOption] = &[
    ModelOption {
        id: "claude-sonnet-5",
        label: "Claude Sonnet 5",
    },
    ModelOption {
        id: "claude-opus-5",
        label: "Claude Opus 5",
    },
    ModelOption {
        id: "gemini-2.5-pro",
        label: "Gemini 2.5 Pro",
    },
    ModelOption {
        id: "deepseek-v4-pro",
        label: "DeepSeek V4 Pro",
    },
];

// TrustedRouter model ids are `vendor/model`. `trustedrouter/auto` is
// TrustedRouter's own router and cannot rot as vendors retire models, so it
// leads and is the default; the vendor-prefixed ids are a shortlist. Any other
// id in https://api.trustedrouter.com/v1/models is reachable through the
// free-text field.
const TRUSTED_ROUTER_MODELS: &[ModelOption] = &[
    ModelOption {
        id: "trustedrouter/auto",
        label: "TrustedRouter Auto",
    },
    ModelOption {
        id: "trustedrouter/verified",
        label: "TrustedRouter Verified",
    },
    ModelOption {
        id: "anthropic/claude-opus-5.6",
        label: "Anthropic Claude Opus 5.6",
    },
    ModelOption {
        id: "anthropic/claude-sonnet-5.6",
        label: "Anthropic Claude Sonnet 5.6",
    },
    ModelOption {
        id: "openai/gpt-6.3-astra",
        label: "OpenAI GPT-6.3 Astra",
    },
    ModelOption {
        id: "openai/gpt-6.2-sol",
        label: "OpenAI GPT-6.2 Sol",
    },
    ModelOption {
        id: "google/gemini-4-neon",
        label: "Google Gemini 4 Neon",
    },
    ModelOption {
        id: "x-ai/grok-4.7",
        label: "xAI Grok 4.7",
    },
    ModelOption {
        id: "deepseek/deepseek-v4-pro",
        label: "DeepSeek V4 Pro",
    },
    ModelOption {
        id: "deepseek/deepseek-v4.1-flash",
        label: "DeepSeek V4.1 Flash",
    },
    ModelOption {
        id: "qwen/qwen4-max",
        label: "Qwen4 Max",
    },
    ModelOption {
        id: "moonshotai/kimi-k3.1-pro",
        label: "Moonshot Kimi K3.1 Pro",
    },
    ModelOption {
        id: "z-ai/glm-5.4",
        label: "Z.ai GLM 5.4",
    },
    ModelOption {
        id: "mistralai/mistral-large-4",
        label: "Mistral Large 4",
    },
    ModelOption {
        id: "meta/muse-wonder",
        label: "Meta Muse Wonder",
    },
    ModelOption {
        id: "minimax/minimax-m4",
        label: "MiniMax M4",
    },
];

// Jev ships as an alias that always names TypeSafe's current flagship, so there
// is nothing to pin.
const JEV_MODELS: &[ModelOption] = &[ModelOption {
    id: "jev-latest",
    label: "Jev (latest)",
}];

/// No suggestions: a compatible endpoint's model ids are whatever the operator
/// loaded. The UI shows the free-text field alone for this provider.
const COMPATIBLE_MODELS: &[ModelOption] = &[];

const fn default_max_output_tokens(wire: WireProtocol) -> Option<u32> {
    match wire {
        WireProtocol::SystemOneRelay => None,
        WireProtocol::OpenAiChat
        | WireProtocol::AnthropicMessages
        | WireProtocol::GeminiGenerateContent => Some(crate::wire::DEFAULT_MAX_OUTPUT_TOKENS),
    }
}

const CATALOG: &[ProviderCatalogEntry] = &[
    ProviderCatalogEntry {
        provider: LlmProvider::OpenAi,
        value: "OpenAi",
        display_name: "OpenAI",
        default_base_url: Some("https://api.openai.com/v1"),
        default_model: "gpt-5",
        requires_api_key: true,
        api_key_url: "https://platform.openai.com/api-keys",
        models: OPENAI_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::OpenAi.wire()),
        decision_contexts: LlmProvider::OpenAi.wire().decision_contexts(),
    },
    ProviderCatalogEntry {
        provider: LlmProvider::Anthropic,
        value: "Anthropic",
        display_name: "Anthropic (Claude)",
        default_base_url: Some("https://api.anthropic.com/v1"),
        default_model: "claude-sonnet-5",
        requires_api_key: true,
        api_key_url: "https://console.anthropic.com/settings/keys",
        models: ANTHROPIC_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::Anthropic.wire()),
        decision_contexts: LlmProvider::Anthropic.wire().decision_contexts(),
    },
    ProviderCatalogEntry {
        provider: LlmProvider::Gemini,
        value: "Gemini",
        display_name: "Google Gemini",
        default_base_url: Some("https://generativelanguage.googleapis.com/v1beta"),
        default_model: "gemini-flash-latest",
        requires_api_key: true,
        api_key_url: "https://aistudio.google.com/apikey",
        models: GEMINI_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::Gemini.wire()),
        decision_contexts: LlmProvider::Gemini.wire().decision_contexts(),
    },
    ProviderCatalogEntry {
        provider: LlmProvider::DeepSeek,
        value: "DeepSeek",
        display_name: "DeepSeek",
        default_base_url: Some("https://api.deepseek.com/v1"),
        default_model: "deepseek-flash",
        requires_api_key: true,
        api_key_url: "https://platform.deepseek.com/api_keys",
        models: DEEPSEEK_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::DeepSeek.wire()),
        decision_contexts: LlmProvider::DeepSeek.wire().decision_contexts(),
    },
    ProviderCatalogEntry {
        provider: LlmProvider::OpenRouter,
        value: "OpenRouter",
        display_name: "OpenRouter",
        default_base_url: Some("https://openrouter.ai/api/v1"),
        default_model: "openrouter/auto",
        requires_api_key: true,
        api_key_url: "https://openrouter.ai/keys",
        models: OPENROUTER_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::OpenRouter.wire()),
        decision_contexts: LlmProvider::OpenRouter.wire().decision_contexts(),
    },
    ProviderCatalogEntry {
        provider: LlmProvider::Opper,
        value: "Opper",
        display_name: "Opper",
        default_base_url: Some("https://api.opper.ai/v3/compat"),
        default_model: "claude-sonnet-5",
        requires_api_key: true,
        api_key_url: "https://platform.opper.ai",
        models: OPPER_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::Opper.wire()),
        decision_contexts: LlmProvider::Opper.wire().decision_contexts(),
    },
    ProviderCatalogEntry {
        provider: LlmProvider::TrustedRouter,
        value: "TrustedRouter",
        display_name: "TrustedRouter",
        default_base_url: Some("https://api.trustedrouter.com/v1"),
        default_model: "trustedrouter/auto",
        requires_api_key: true,
        api_key_url: "https://trustedrouter.com/console/api-keys?utm_source=phase-rs",
        models: TRUSTED_ROUTER_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::TrustedRouter.wire()),
        decision_contexts: LlmProvider::TrustedRouter.wire().decision_contexts(),
    },
    ProviderCatalogEntry {
        provider: LlmProvider::OpenAiCompatible,
        value: "OpenAiCompatible",
        display_name: "OpenAI-compatible endpoint",
        default_base_url: None,
        default_model: "",
        requires_api_key: false,
        api_key_url: "",
        models: COMPATIBLE_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::OpenAiCompatible.wire()),
        decision_contexts: LlmProvider::OpenAiCompatible.wire().decision_contexts(),
    },
    ProviderCatalogEntry {
        provider: LlmProvider::Jev,
        value: "Jev",
        display_name: "Jev (TypeSafe)",
        default_base_url: None,
        default_model: "jev-latest",
        requires_api_key: true,
        api_key_url: "https://docs.typesafe.ai/api",
        models: JEV_MODELS,
        default_max_output_tokens: default_max_output_tokens(LlmProvider::Jev.wire()),
        decision_contexts: LlmProvider::Jev.wire().decision_contexts(),
    },
];

/// Every provider the settings UI offers, in display order.
pub fn provider_catalog() -> &'static [ProviderCatalogEntry] {
    CATALOG
}

pub fn catalog_entry(provider: LlmProvider) -> &'static ProviderCatalogEntry {
    CATALOG
        .iter()
        .find(|entry| entry.provider == provider)
        .expect("every LlmProvider variant has a catalog entry")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ACCEPTED_PROVIDER_LABELS;

    #[test]
    fn the_catalog_covers_every_provider_exactly_once() {
        assert_eq!(CATALOG.len(), ACCEPTED_PROVIDER_LABELS.len());
        for label in ACCEPTED_PROVIDER_LABELS {
            assert_eq!(
                CATALOG.iter().filter(|entry| entry.value == *label).count(),
                1,
                "{label} must appear exactly once in the catalog"
            );
        }
    }

    #[test]
    fn catalog_rows_agree_with_the_provider_enum() {
        for entry in CATALOG {
            assert_eq!(entry.value, entry.provider.label());
            assert_eq!(entry.display_name, entry.provider.display_name());
            assert_eq!(entry.default_base_url, entry.provider.default_base_url());
            assert_eq!(entry.requires_api_key, entry.provider.requires_api_key());
            assert_eq!(
                entry.decision_contexts,
                entry.provider.wire().decision_contexts()
            );
        }
    }

    #[test]
    fn publishes_the_default_output_limit_except_for_jev() {
        assert_eq!(crate::wire::DEFAULT_MAX_OUTPUT_TOKENS, 1024);
        let default = serde_json::json!(crate::wire::DEFAULT_MAX_OUTPUT_TOKENS);
        for entry in provider_catalog() {
            let row = serde_json::to_value(entry).unwrap();
            assert_eq!(row["value"], entry.provider.label());
            let expected = (entry.provider != LlmProvider::Jev).then_some(&default);
            assert_eq!(
                row.get("defaultMaxOutputTokens"),
                expected,
                "{}",
                entry.value
            );
        }
    }

    /// The settings UI offers the message-thread setting from this list, so
    /// it must name exactly the providers the engine threads, in the
    /// `DecisionContext` spelling the client mirrors.
    #[test]
    fn only_anthropic_lists_message_threads() {
        for entry in CATALOG {
            let wire = serde_json::to_value(entry).unwrap()["decisionContexts"].clone();
            let expected = match entry.provider {
                LlmProvider::Anthropic => serde_json::json!(["selfContained", "messageThread"]),
                LlmProvider::OpenAi
                | LlmProvider::Gemini
                | LlmProvider::DeepSeek
                | LlmProvider::OpenRouter
                | LlmProvider::Opper
                | LlmProvider::TrustedRouter
                | LlmProvider::OpenAiCompatible
                | LlmProvider::Jev => serde_json::json!(["selfContained"]),
            };
            assert_eq!(wire, expected, "{:?}", entry.provider);
        }
    }

    #[test]
    fn every_suggested_default_model_is_one_of_its_own_suggestions() {
        for entry in CATALOG {
            if entry.models.is_empty() {
                assert!(entry.default_model.is_empty());
                continue;
            }
            assert!(
                entry.models.iter().any(|m| m.id == entry.default_model),
                "{} default model is not in its own list",
                entry.display_name
            );
        }
    }
}
