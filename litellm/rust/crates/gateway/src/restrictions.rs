//! Provider and credential checks for gateway configurations at boot and reload.

use std::collections::HashMap;

use litellm_auth_aws::AwsCredentialSource;
use litellm_config::Config;
use litellm_core_utils::get_llm_provider_logic::LlmProviders;
use litellm_env::Lookup;
use litellm_inference::provider::resolve_llm_provider;

use crate::Error;

pub(crate) fn validate(
    config: &Config,
    environment: &dyn Lookup,
    providers: &HashMap<&str, bool>,
) -> Result<(), Error> {
    for model in &config.model_list {
        let params = &model.litellm_params;
        let resolved = resolve_llm_provider(
            &params.model,
            params.custom_llm_provider.as_deref(),
            "messages",
        )
        .map_err(|_| Error::ProviderNotAllowed)?;
        let provider: &str = resolved.provider.into();
        if resolved.provider == LlmProviders::Anthropic
            && environment
                .get(crate::workload_identity::FEDERATION_RULE)
                .is_some()
            && (params.api_key.is_some()
                || params
                    .api_base
                    .as_deref()
                    .is_some_and(|base| !crate::workload_identity::allowed_base(base)))
        {
            return Err(litellm_auth::Error::InvalidConfiguration(
                litellm_auth::ErrorDetail::MixedInputSources {
                    provider: "Anthropic WIF",
                },
            )
            .into());
        }
        if providers.get(provider) != Some(&true)
            || resolved.model.is_empty()
            || resolved.model.contains('*')
        {
            return Err(Error::ProviderNotAllowed);
        }
        if resolved.provider == LlmProviders::VertexAi {
            let vertex = &params.vertex;
            if !resolved.model.starts_with("gemini-") || resolved.model.contains('/') {
                return Err(Error::ProviderNotAllowed);
            }
            if params.api_key.is_some()
                || params.api_base.is_some()
                || vertex.vertex_credentials.is_some()
                || vertex.vertex_ai_credentials.is_some()
                || vertex.vertex_ai_project.is_some()
                || vertex.vertex_ai_location.is_some()
                || vertex.vertex_project.is_none()
                || vertex.vertex_location.is_none()
                || environment.get("GCE_METADATA_HOST").is_some()
            {
                return Err(Error::DirectCredentialsRequired);
            }
        }
        if params.litellm_credential_name.is_some()
            || params
                .api_key
                .as_ref()
                .is_some_and(|key| key.expose().starts_with("oidc/"))
        {
            return Err(Error::DirectCredentialsRequired);
        }
        if resolved.provider != LlmProviders::Bedrock {
            continue;
        }
        let bearer = match &params.api_key {
            Some(key) => !key.expose().is_empty(),
            None => environment
                .get("AWS_BEARER_TOKEN_BEDROCK")
                .is_some_and(|key| !key.is_empty()),
        };
        if bearer {
            continue;
        }
        if !matches!(
            AwsCredentialSource::from_params(&params.aws, &|_| None),
            AwsCredentialSource::HostSupplied(_)
        ) || environment.get("AWS_PROFILE_NAME").is_some()
            || environment.get("AWS_ROLE_NAME").is_some()
        {
            return Err(Error::DirectCredentialsRequired);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rstest::rstest;

    use super::*;
    use crate::{Resources, resources::PROVIDERS};

    fn config(params: &str) -> Config {
        Config::from_yaml(&format!(
            "model_list:\n  - model_name: selected\n    litellm_params: {{{params}}}\n"
        ))
        .unwrap()
    }

    #[rstest]
    #[case::openai("model: openai/test-model", true)]
    #[case::anthropic("model: anthropic/test-model", true)]
    #[case::bedrock("model: bedrock/test-model, api_key: test-token", true)]
    #[case::explicit_provider("model: test-model, custom_llm_provider: openai", true)]
    #[case::gemini("model: gemini/test-model", false)]
    #[case::vertex("model: vertex_ai/test-model", false)]
    #[case::azure("model: azure/test-model", false)]
    #[case::compatible("model: openai_like/test-model", false)]
    #[case::provider_override("model: openai/test-model, custom_llm_provider: azure", false)]
    #[case::unqualified("model: test-model", false)]
    #[case::wildcard("model: openai/*", false)]
    #[case::empty_model("model: 'openai/'", false)]
    fn checks_the_effective_provider(#[case] params: &str, #[case] accepted: bool) {
        let result = validate(&config(params), &|_: &str| None, &PROVIDERS);
        assert_eq!(result.is_ok(), accepted);
        if !accepted {
            assert!(matches!(result, Err(Error::ProviderNotAllowed)));
        }
    }

    #[rstest]
    #[case::metadata_only("", None, true)]
    #[case::api_key(", api_key: caller-token", None, false)]
    #[case::custom_url(", api_base: 'https://disallowed.invalid'", None, false)]
    #[case::file(", vertex_credentials: /tmp/key.json", None, false)]
    #[case::legacy_credentials(", vertex_ai_credentials: /tmp/key.json", None, false)]
    #[case::metadata_override("", Some(("GCE_METADATA_HOST", "disallowed.invalid")), false)]
    fn vertex_requires_the_existing_metadata_identity(
        #[case] extra: &str,
        #[case] env: Option<(&str, &str)>,
        #[case] allowed: bool,
    ) {
        let configured = config(&format!(
            "model: vertex_ai/gemini-test, vertex_project: project, vertex_location: global{extra}"
        ));
        let result = validate(
            &configured,
            &|name: &str| {
                env.filter(|(key, _)| *key == name)
                    .map(|(_, v)| v.to_owned())
            },
            &PROVIDERS,
        );
        assert_eq!(result.is_ok(), allowed);
    }

    #[rstest]
    #[case::bearer("api_key: test-token", None, true)]
    #[case::environment_bearer("", Some(("AWS_BEARER_TOKEN_BEDROCK", "test-token")), true)]
    #[case::keys(
        "aws_access_key_id: test-id, aws_secret_access_key: test-secret",
        None,
        true
    )]
    #[case::session(
        "aws_access_key_id: test-id, aws_secret_access_key: test-secret, aws_session_token: test-session",
        None,
        true
    )]
    #[case::missing("", None, false)]
    #[case::partial_keys("aws_access_key_id: test-id", None, false)]
    #[case::ambient_keys("", Some(("AWS_ACCESS_KEY_ID", "test-id")), false)]
    #[case::empty_bearer("api_key: ''", Some(("AWS_BEARER_TOKEN_BEDROCK", "test-token")), false)]
    #[case::profile("aws_profile_name: default", None, false)]
    #[case::role("aws_role_name: test-role", None, false)]
    #[case::keys_and_profile(
        "aws_access_key_id: test-id, aws_secret_access_key: test-secret, aws_profile_name: default",
        None,
        false
    )]
    #[case::keys_and_role(
        "aws_access_key_id: test-id, aws_secret_access_key: test-secret, aws_role_name: test-role",
        None,
        false
    )]
    #[case::environment_profile("aws_access_key_id: test-id, aws_secret_access_key: test-secret", Some(("AWS_PROFILE_NAME", "default")), false)]
    #[case::environment_role("aws_access_key_id: test-id, aws_secret_access_key: test-secret", Some(("AWS_ROLE_NAME", "test-role")), false)]
    #[case::empty_session(
        "aws_access_key_id: test-id, aws_secret_access_key: test-secret, aws_session_token: ' '",
        None,
        false
    )]
    fn bedrock_requires_direct_credentials(
        #[case] params: &str,
        #[case] variable: Option<(&str, &str)>,
        #[case] accepted: bool,
    ) {
        let config = config(&format!("model: bedrock/test-model, {params}"));
        let environment = |name: &str| {
            variable
                .filter(|(key, _)| *key == name)
                .map(|(_, value)| value.to_owned())
        };
        let result = validate(&config, &environment, &PROVIDERS);
        assert_eq!(result.is_ok(), accepted);
        if !accepted {
            assert!(matches!(result, Err(Error::DirectCredentialsRequired)));
        }
    }

    #[rstest]
    #[case::oidc("api_key: oidc/env/TOKEN")]
    #[case::named_credential("litellm_credential_name: indirect")]
    fn rejects_indirect_credentials(#[case] params: &str) {
        let result = validate(
            &config(&format!("model: anthropic/test-model, {params}")),
            &|_: &str| None,
            &PROVIDERS,
        );
        assert!(matches!(result, Err(Error::DirectCredentialsRequired)));
    }

    #[rstest]
    #[case::provider("model: gemini/test-model")]
    #[case::credential("model: bedrock/test-model")]
    fn checks_boot_and_reload(#[case] params: &str) {
        crate::install_crypto_provider();
        let environment: Arc<dyn Lookup + Send + Sync> = Arc::new(|_: &str| None);
        let initial = Resources::over(&Config::default(), environment.clone()).unwrap();
        let next = config(params);
        assert!(Resources::over(&next, environment.clone()).is_err());
        assert!(Resources::sharing(&next, environment, initial.core).is_err());
    }

    #[rstest]
    fn unrelated_configuration_is_left_to_upstream() {
        let config = Config::from_yaml(
            "model_list:\n  - model_name: selected\n    litellm_params:\n      model: anthropic/test-model\n      api_key: test-token\n      api_base: https://example.invalid\nrouter_settings:\n  fallbacks: [{selected: [backup]}]\nlitellm_settings:\n  callbacks: [s3]\ngeneral_settings:\n  database_url: postgresql://localhost/test\n",
        ).unwrap();
        assert!(validate(&config, &|_: &str| None, &PROVIDERS).is_ok());
    }

    #[rstest]
    #[case::enabled(Some(true), true)]
    #[case::disabled(Some(false), false)]
    #[case::missing(None, false)]
    fn uses_the_supplied_provider_map(#[case] enabled: Option<bool>, #[case] accepted: bool) {
        let providers = enabled
            .map(|value| ("anthropic", value))
            .into_iter()
            .collect();
        let result = validate(
            &config("model: anthropic/test-model"),
            &|_: &str| None,
            &providers,
        );
        assert_eq!(result.is_ok(), accepted);
        if !accepted {
            assert!(matches!(result, Err(Error::ProviderNotAllowed)));
        }
    }
}
