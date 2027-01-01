//! Bind the configured Google workload identity to the existing Messages auth hook.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use litellm_auth::{Error, ErrorDetail};
use litellm_core_utils::get_llm_provider_logic::LlmProviders;
use litellm_env::Lookup;
use litellm_http::{ClientVariant, HttpClientPool, HttpSettings, Resolution};
use litellm_inference::provider::resolve_llm_provider;
use litellm_inference_messages::WorkloadIdentity;
use litellm_llms::anthropic::workload_identity::{FederationConfig, GcpWorkloadIdentity};
use litellm_llms_types::providers::anthropic::API_BASE;
use litellm_secret_value::SecretValue;

pub(crate) const FEDERATION_RULE: &str = "ANTHROPIC_FEDERATION_RULE_ID";

/// Limits the shared credential source to the configured Anthropic destination.
pub(crate) struct AnthropicIdentity(GcpWorkloadIdentity);

pub(crate) fn configured(
    environment: &dyn Lookup,
    pool: &HttpClientPool,
) -> Result<Option<Arc<AnthropicIdentity>>, crate::Error> {
    let names = [
        FEDERATION_RULE,
        "ANTHROPIC_ORGANIZATION_ID",
        "ANTHROPIC_SERVICE_ACCOUNT_ID",
        "ANTHROPIC_WORKSPACE_ID",
    ];
    let values = names.map(|name| environment.get(name));
    if values.iter().all(Option::is_none) {
        return Ok(None);
    }
    let [rule, organization, account, workspace] = values;
    let required = |value: Option<String>, subject| {
        value
            .filter(|value| !value.trim().is_empty())
            .ok_or(Error::InvalidConfiguration(ErrorDetail::Empty { subject }))
    };
    let config = FederationConfig {
        federation_rule_id: required(rule, names[0])?,
        organization_id: required(organization, names[1])?,
        service_account_id: required(account, names[2])?,
        workspace_id: required(workspace, names[3])?,
    };
    for name in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"] {
        if environment.get(name).is_some() {
            return Err(Error::InvalidConfiguration(ErrorDetail::MixedInputSources {
                provider: "Anthropic WIF",
            })
            .into());
        }
    }
    for name in ["ANTHROPIC_API_BASE", "ANTHROPIC_BASE_URL"] {
        if environment
            .get(name)
            .is_some_and(|base| !allowed_base(&base))
        {
            return Err(
                Error::InvalidConfiguration(ErrorDetail::RequestControlledEndpoint {
                    provider: "Anthropic WIF",
                })
                .into(),
            );
        }
    }
    let http = pool.client(
        &Resolution::from(&HttpSettings::default()).config,
        ClientVariant::NoRedirect,
    )?;
    Ok(Some(Arc::new(AnthropicIdentity(GcpWorkloadIdentity::new(
        config, http,
    )))))
}

pub(crate) fn allowed_base(base: &str) -> bool {
    base.trim_end_matches('/') == API_BASE
}

impl WorkloadIdentity for AnthropicIdentity {
    fn token<'a>(
        &'a self,
        params: &'a litellm_config::LitellmParams,
        api_base: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<SecretValue>, Error>> {
        Box::pin(async move {
            if !resolve_llm_provider(
                &params.model,
                params.custom_llm_provider.as_deref(),
                "messages",
            )
            .is_ok_and(|resolved| resolved.provider == LlmProviders::Anthropic)
            {
                return Ok(None);
            }
            if api_base
                .or(params.api_base.as_deref())
                .is_some_and(|base| !allowed_base(base))
            {
                return Err(Error::InvalidConfiguration(
                    ErrorDetail::RequestControlledEndpoint {
                        provider: "Anthropic WIF",
                    },
                ));
            }
            self.0.token().await.map(Some)
        })
    }
}

#[cfg(test)]
mod tests {
    use litellm_config::Config;
    use rstest::rstest;

    use super::*;

    fn variables(name: &str) -> Option<String> {
        match name {
            FEDERATION_RULE => Some("rule".into()),
            "ANTHROPIC_ORGANIZATION_ID" => Some("organization".into()),
            "ANTHROPIC_SERVICE_ACCOUNT_ID" => Some("account".into()),
            "ANTHROPIC_WORKSPACE_ID" => Some("workspace".into()),
            _ => None,
        }
    }

    #[rstest]
    fn absence_of_federation_preserves_static_credentials() {
        crate::install_crypto_provider();
        let environment: Arc<dyn Lookup + Send + Sync> =
            Arc::new(|name: &str| (name == "ANTHROPIC_API_KEY").then(|| "provider-key".into()));
        let resources = crate::Resources::over(&Config::default(), environment).unwrap();
        assert!(resources.anthropic_identity.is_none());
    }

    #[rstest]
    #[case::missing_rule(FEDERATION_RULE)]
    #[case::missing_organization("ANTHROPIC_ORGANIZATION_ID")]
    #[case::missing_account("ANTHROPIC_SERVICE_ACCOUNT_ID")]
    #[case::missing_workspace("ANTHROPIC_WORKSPACE_ID")]
    fn incomplete_federation_fails_boot(#[case] missing: &'static str) {
        crate::install_crypto_provider();
        let environment: Arc<dyn Lookup + Send + Sync> = Arc::new(move |name: &str| {
            if name == missing {
                None
            } else {
                variables(name)
            }
        });
        assert!(matches!(
            crate::Resources::over(&Config::default(), environment),
            Err(crate::Error::ProviderAuth(_))
        ));
    }

    #[rstest]
    #[case::api_key("ANTHROPIC_API_KEY", "provider-key")]
    #[case::auth_token("ANTHROPIC_AUTH_TOKEN", "provider-token")]
    #[case::api_base("ANTHROPIC_API_BASE", "https://unapproved.invalid")]
    #[case::base_url("ANTHROPIC_BASE_URL", "https://unapproved.invalid")]
    fn federation_rejects_conflicting_host_credentials_and_destinations(
        #[case] setting: &'static str,
        #[case] value: &'static str,
    ) {
        crate::install_crypto_provider();
        let environment: Arc<dyn Lookup + Send + Sync> = Arc::new(move |name: &str| {
            if name == setting {
                Some(value.into())
            } else {
                variables(name)
            }
        });
        assert!(matches!(
            crate::Resources::over(&Config::default(), environment),
            Err(crate::Error::ProviderAuth(_))
        ));
    }

    #[rstest]
    #[case::key("api_key: provider-key")]
    #[case::destination("api_base: https://unapproved.invalid")]
    fn federation_rejects_conflicting_model_credentials(#[case] setting: &str) {
        crate::install_crypto_provider();
        let config = Config::from_yaml(&format!("model_list:\n  - model_name: claude\n    litellm_params:\n      model: anthropic/test-model\n      {setting}\n")).unwrap();
        assert!(matches!(
            crate::Resources::over(&config, Arc::new(variables)),
            Err(crate::Error::ProviderAuth(_))
        ));
    }

    #[rstest]
    #[case::non_anthropic("openai/test-model", None, false)]
    #[case::custom_destination("anthropic/test-model", Some("https://unapproved.invalid"), true)]
    #[tokio::test]
    async fn request_destinations_cannot_receive_the_workload_token(
        #[case] model: &str,
        #[case] api_base: Option<&str>,
        #[case] rejected: bool,
    ) {
        crate::install_crypto_provider();
        let resources = crate::Resources::over(&Config::default(), Arc::new(variables)).unwrap();
        let params = litellm_config::LitellmParams {
            model: model.into(),
            ..Default::default()
        };
        let result = resources
            .anthropic_identity
            .unwrap()
            .token(&params, api_base)
            .await;
        if rejected {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap(), None);
        }
    }
}
