//! Mandatory policy for the standalone OpenCode gateway, checked on boot and reload.

use crate::Error;
use litellm_config::Config;
use litellm_env::Lookup;

pub const DISABLED_ENDPOINT: &str = litellm_http::egress::DISABLED_ENDPOINT;

fn denied(setting: &'static str) -> Error {
    Error::Restricted(setting)
}

pub(crate) fn http_environment(environment: &impl Lookup) -> litellm_http::HttpSettingsLayer {
    litellm_http::HttpSettingsLayer {
        // Cargo and host tooling may supply this variable; it never changes the gateway's roots.
        ssl_cert_file: None,
        ..litellm_http::HttpSettingsLayer::from_environment(environment)
    }
}

pub fn validate(config: &Config) -> Result<(), Error> {
    for model in &config.model_list {
        let params = &model.litellm_params;
        let Some((provider, name)) = params.model.split_once('/') else {
            return Err(denied("model must explicitly name openai/ or anthropic/"));
        };
        // Gemini/Vertex, Bedrock, Azure, OpenRouter, and generic OpenAI-compatible providers are disabled.
        if !matches!(provider, "openai" | "anthropic")
            || name.is_empty()
            || name.contains(['/', '*'])
        {
            return Err(denied("provider or wildcard model"));
        }
        if model.model_name.is_empty() || model.model_name.contains(['*', ',']) {
            return Err(denied("wildcard or compound model name"));
        }
        let allowed = [
            "model",
            "api_key",
            "timeout",
            "stream_timeout",
            "tpm",
            "rpm",
            "itpm",
            "otpm",
            "max_budget",
            "budget_duration",
            "drop_params",
            "max_tokens",
            "temperature",
            "top_p",
        ];
        if model.written_params.as_mapping().is_none_or(|fields| {
            fields
                .keys()
                .any(|key| key.as_str().is_none_or(|key| !allowed.contains(&key)))
        }) {
            return Err(denied("model connection override or unapproved parameter"));
        }
        if params
            .api_key
            .as_ref()
            .is_some_and(|key| key.expose().starts_with("oidc/"))
        {
            return Err(denied("provider credential federation"));
        }
    }
    let router = &config.router_settings;
    if router.fallbacks.is_some()
        || router.context_window_fallbacks.is_some()
        || router.content_policy_fallbacks.is_some()
        || router.default_fallbacks.is_some()
        || router.model_group_alias.is_some()
        || router.routing_groups.is_some()
        || router.enable_weighted_failover == Some(true)
        || router.fallback_on_unsupported_params == Some(true)
        || !router.additional_fields.is_empty()
    {
        return Err(denied("router fallback, alias, or extension"));
    }
    let general = &config.general_settings;
    if general.allow_client_side_credentials
        || general.forward_client_headers_to_llm_api == Some(true)
        || general.custom_auth.is_some()
        || general.plugins.is_some()
        || general.pass_through_endpoints.is_some()
        || general.litellm_license.is_some()
        || general.tracing.is_some()
        || general.infer_model_from_keys == Some(true)
        || general.dangerously_permit_weak_or_unset_master_key == Some(true)
        || general.public_routes.is_some()
        || general.enable_public_model_hub
        || !general.additional_fields.is_empty()
    {
        return Err(denied(
            "general external integration or credential override",
        ));
    }
    let settings = &config.litellm_settings;
    if settings.callbacks.is_some()
        || settings.success_callback.is_some()
        || settings.failure_callback.is_some()
        || settings.service_callback.is_some()
        || settings.model_cost_map_url.is_some()
        || settings.blog_posts_url.is_some()
        || settings.autorouter_presets_url.is_some()
        || settings.anthropic_beta_headers_url.is_some()
        || !settings.additional_fields.is_empty()
    {
        return Err(denied("callback, remote registry, or settings extension"));
    }
    if !config.mcp_servers.is_empty()
        || !config.callback_settings.is_empty()
        || !config.default_vertex_config.is_empty()
        || !config.assistant_settings.is_empty()
        || !config.credential_list.is_empty()
        || !config.guardrails.is_empty()
        || !config.prompts.is_empty()
        || !config.sandbox_tools.is_empty()
        || !config.search_tools.is_empty()
        || !config.files_settings.is_empty()
        || !config.finetune_settings.is_empty()
        || !config.mcp_tools.is_empty()
        || !config.vector_store_registry.is_empty()
        || !config.worker_registry.is_empty()
        || !config.agents.is_empty()
        || !config.agent_list.is_empty()
        || !config.policies.is_empty()
        || !config.policy_attachments.is_empty()
        || !config.additional_fields.is_empty()
    {
        return Err(denied("external integration or configuration extension"));
    }
    Ok(())
}

pub fn environment(environment: &dyn Lookup) -> Result<(), Error> {
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "OPENAI_API_BASE",
        "OPENAI_BASE_URL",
        "ANTHROPIC_API_BASE",
        "ANTHROPIC_BASE_URL",
        "OPENAI_LIKE_API_BASE",
        "LITELLM_MODEL_COST_MAP_URL",
        "ANTHROPIC_BETA_HEADERS_URL",
        "LITELLM_LICENSE",
        "LITELLM_FORWARD_UPSTREAM",
    ] {
        if environment.get(name).is_some_and(|value| !value.is_empty()) {
            return Err(denied(name));
        }
    }
    Ok(())
}

/// Routing controls are forbidden even when hidden in request metadata.
pub fn request(fields: &serde_json::Map<String, serde_json::Value>) -> Result<(), Error> {
    let allowed = [
        "model",
        "messages",
        "max_tokens",
        "stream",
        "system",
        "temperature",
        "top_p",
        "top_k",
        "stop_sequences",
        "tools",
        "tool_choice",
        "thinking",
        "output_config",
        "metadata",
        "service_tier",
    ];
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(denied("request routing override or unapproved field"));
    }
    if let Some(metadata) = fields.get("metadata")
        && metadata
            .as_object()
            .is_none_or(|values| values.keys().any(|key| key != "user_id"))
    {
        return Err(denied("request metadata routing override"));
    }
    if fields
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|tools| {
            tools
                .iter()
                .any(|tool| tool.get("type").is_some_and(|kind| kind != "custom"))
        })
    {
        return Err(denied("provider-hosted tool or remote connector"));
    }
    if fields.values().any(remote_source) {
        return Err(denied("remote media source"));
    }
    Ok(())
}

fn remote_source(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(fields) => {
            fields
                .get("source")
                .and_then(|source| source.get("type"))
                .is_some_and(|kind| kind == "url")
                || fields.values().any(remote_source)
        }
        serde_json::Value::Array(values) => values.iter().any(remote_source),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::claude("anthropic/claude-sonnet-5-6", true)]
    #[case::openai("openai/gpt-6.2-sol", true)]
    #[case::gemini("gemini/gemini-model", false)]
    #[case::vertex("vertex_ai/claude-model", false)]
    #[case::bedrock("bedrock/claude-model", false)]
    #[case::compatible("openai_like/gpt-model", false)]
    #[case::unqualified("claude-model", false)]
    #[case::wildcard("openai/*", false)]
    fn only_explicit_approved_providers_are_accepted(#[case] model: &str, #[case] accepted: bool) {
        let config = Config::from_yaml(&format!(
            "model_list:\n  - model_name: selected\n    litellm_params:\n      model: {model}\n"
        ))
        .unwrap();
        assert_eq!(validate(&config).is_ok(), accepted);
    }

    #[rstest]
    #[case::url(
        "model_list: [{model_name: selected, litellm_params: {model: anthropic/claude, api_base: 'https://disabled.invalid'}}]"
    )]
    #[case::fallback("router_settings: {fallbacks: [{selected: [other]}]}")]
    #[case::alias("router_settings: {model_group_alias: {selected: other}}")]
    #[case::context_fallback("router_settings: {context_window_fallbacks: [{selected: [other]}]}")]
    #[case::content_fallback("router_settings: {content_policy_fallbacks: [{selected: [other]}]}")]
    #[case::default_fallback("router_settings: {default_fallbacks: [other]}")]
    #[case::callback("litellm_settings: {callbacks: [s3_v2]}")]
    #[case::pricing("litellm_settings: {model_cost_map_url: 'https://disabled.invalid/prices'}")]
    #[case::client_credentials("general_settings: {allow_client_side_credentials: true}")]
    #[case::forward_headers("general_settings: {forward_client_headers_to_llm_api: true}")]
    #[case::unknown("unapproved_integration: {}")]
    fn configurations_cannot_expand_the_policy(#[case] yaml: &str) {
        assert!(validate(&Config::from_yaml(yaml).unwrap()).is_err());
    }

    #[rstest]
    #[case::body_url(serde_json::json!({"api_base": "https://disabled.invalid"}))]
    #[case::fallback(serde_json::json!({"fallbacks": ["other"]}))]
    #[case::metadata(serde_json::json!({"metadata": {"deployment": "other"}}))]
    #[case::mcp(serde_json::json!({"mcp_servers": [{"url": "https://disabled.invalid"}]}))]
    #[case::remote_image(serde_json::json!({"messages": [{"role": "user", "content": [{"type": "image", "source": {"type": "url", "url": "https://disabled.invalid/image"}}]}]}))]
    fn request_overrides_are_rejected(#[case] body: serde_json::Value) {
        assert!(request(body.as_object().unwrap()).is_err());
    }

    #[rstest]
    #[case::proxy("HTTPS_PROXY")]
    #[case::lowercase_proxy("https_proxy")]
    #[case::provider_url("ANTHROPIC_BASE_URL")]
    #[case::catalog("LITELLM_MODEL_COST_MAP_URL")]
    #[case::license("LITELLM_LICENSE")]
    fn environment_overrides_are_rejected(#[case] name: &'static str) {
        let lookup = move |asked: &str| (asked == name).then(|| DISABLED_ENDPOINT.to_owned());
        assert!(environment(&lookup).is_err());
    }

    #[rstest]
    #[case::liveliness("GET", "/health/liveliness", true)]
    #[case::readiness("GET", "/health/readiness", true)]
    #[case::post("POST", "/health/readiness", false)]
    #[case::subpath("GET", "/health/readiness/anything", false)]
    #[case::query("GET", "/health/readiness?model=other", false)]
    #[case::inference("POST", "/v1/messages", false)]
    #[tokio::test]
    async fn only_exact_health_probes_are_admitted_without_a_credential(
        #[case] method: &str,
        #[case] path: &str,
        #[case] accepted: bool,
    ) {
        let config = Config::default();
        let admit = std::sync::Arc::new(crate::Admit::over(&config, vec![]));
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(admit.admit(request).await.is_ok(), accepted);
    }

    #[rstest]
    fn environment_ca_files_cannot_replace_the_gateways_trust_roots() {
        let lookup = |name: &str| (name == "SSL_CERT_FILE").then(|| "unapproved.pem".to_owned());
        let settings = litellm_http::HttpSettings::from_layers([http_environment(&lookup)]);
        assert_eq!(
            litellm_http::Resolution::from(&settings).config.verify,
            litellm_http::Verify::BuiltInRoots
        );
    }

    #[rstest]
    #[tokio::test]
    async fn a_reload_cannot_expand_the_served_policy() {
        crate::install_crypto_provider();
        let config = Config::default();
        let resources =
            crate::Resources::over(&config, std::sync::Arc::new(|_: &str| None)).unwrap();
        let state =
            crate::AppState::over(&config, &litellm_config::Environment::default(), &resources)
                .await
                .unwrap();
        let disallowed =
            Config::from_yaml("router_settings: {fallbacks: [{approved: [unapproved]}]}").unwrap();
        assert!(matches!(
            state.next(&disallowed).await,
            Err(Error::Restricted(_))
        ));
        state
            .next(&config)
            .await
            .expect("the original policy can still be served");
        state.close().await;
    }
}
