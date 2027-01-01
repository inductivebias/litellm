//! Google metadata identity exchanged for cached Anthropic workload credentials.

use std::time::Duration;

use litellm_auth::{Error, ErrorDetail};
use litellm_http::Client;
use litellm_llms_types::providers::anthropic::{API_BASE, OAUTH_TOKEN_PATH};
use litellm_secret_value::SecretValue;
use serde::Serialize;
use serde_json::Value;
use tokio::{sync::Mutex, time::Instant};

const METADATA_IDENTITY: &str =
    "http://169.254.169.254/computeMetadata/v1/instance/service-accounts/default/identity";
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CACHE_AGE: Duration = Duration::from_secs(300);

/// Operator-owned federation identifiers; request bodies cannot override them.
#[derive(Clone, Debug, Serialize)]
pub struct FederationConfig {
    pub federation_rule_id: String,
    pub organization_id: String,
    pub service_account_id: String,
    pub workspace_id: String,
}

/// A shared, bounded credential cache; failed refreshes briefly coalesce too.
#[derive(Debug)]
struct CachedCredential {
    value: Result<SecretValue, Error>,
    refresh_at: Instant,
}

/// The HTTP client must disable redirects and proxies. Production URLs are fixed.
#[derive(Debug)]
pub struct GcpWorkloadIdentity {
    config: FederationConfig,
    http: Client,
    cached: Mutex<Option<CachedCredential>>,
    metadata_url: String,
    exchange_url: String,
}

impl GcpWorkloadIdentity {
    pub fn new(config: FederationConfig, http: Client) -> Self {
        Self {
            config,
            http,
            cached: Mutex::new(None),
            metadata_url: METADATA_IDENTITY.to_owned(),
            exchange_url: format!("{API_BASE}{OAUTH_TOKEN_PATH}"),
        }
    }

    pub async fn token(&self) -> Result<SecretValue, Error> {
        let mut cached = self.cached.lock().await;
        if let Some(credential) = cached.as_ref()
            && Instant::now() < credential.refresh_at
        {
            return credential.value.clone();
        }
        let started = Instant::now();
        let (value, refresh_after) = match self.exchange().await {
            Ok((token, lifetime)) => {
                let refresh_after = (lifetime - lifetime / 10).min(MAX_CACHE_AGE);
                if started.elapsed() >= refresh_after {
                    return Err(invalid_response("Anthropic token lifetime"));
                }
                tracing::info!(
                    expires_in = lifetime.as_secs(),
                    refresh_after_seconds = refresh_after.as_secs(),
                    "Anthropic workload identity credential renewed"
                );
                (Ok(token), refresh_after)
            }
            Err(error) => (Err(error), started.elapsed() + Duration::from_secs(1)),
        };
        *cached = Some(CachedCredential {
            value: value.clone(),
            refresh_at: started + refresh_after,
        });
        value
    }

    async fn exchange(&self) -> Result<(SecretValue, Duration), Error> {
        let response = self
            .http
            .get(&self.metadata_url)
            .header("Metadata-Flavor", "Google")
            .query(&[("audience", API_BASE), ("format", "full")])
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(http_error)?;
        let bytes = response_bytes(response, "Google workload identity").await?;
        let identity = std::str::from_utf8(&bytes).map_err(|cause| {
            Error::CredentialAcquisition(ErrorDetail::failed("decode Google identity", cause))
        })?;
        if identity.trim().is_empty() {
            return Err(invalid_response("Google workload identity"));
        }
        #[derive(Serialize)]
        struct Exchange<'a> {
            grant_type: &'static str,
            assertion: &'a str,
            #[serde(flatten)]
            config: &'a FederationConfig,
        }
        let response = self
            .http
            .post(&self.exchange_url)
            .json(&Exchange {
                grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
                assertion: identity.trim(),
                config: &self.config,
            })
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(http_error)?;
        let bytes = response_bytes(response, "Anthropic token exchange").await?;
        let response: Value = serde_json::from_slice(&bytes).map_err(|cause| {
            Error::CredentialAcquisition(ErrorDetail::failed("decode token response", cause))
        })?;
        let token = response
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_response("Anthropic access token"))?;
        let lifetime = response
            .get("expires_in")
            .and_then(Value::as_u64)
            .filter(|seconds| (1..=86400).contains(seconds))
            .ok_or_else(|| invalid_response("Anthropic token lifetime"))?;
        if !response
            .get("token_type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("bearer"))
        {
            return Err(invalid_response("Anthropic token type"));
        }
        Ok((SecretValue::new(token), Duration::from_secs(lifetime)))
    }
}

async fn response_bytes(
    mut response: reqwest::Response,
    operation: &'static str,
) -> Result<Vec<u8>, Error> {
    if response.status() != reqwest::StatusCode::OK {
        return Err(Error::CredentialAcquisition(
            ErrorDetail::UnexpectedStatus {
                operation,
                status: response.status().as_u16(),
            },
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(http_error)? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(invalid_response(operation));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn http_error(cause: reqwest::Error) -> Error {
    Error::CredentialAcquisition(ErrorDetail::failed(
        "workload identity request",
        litellm_http::Error::from(cause),
    ))
}

fn invalid_response(subject: &'static str) -> Error {
    Error::CredentialAcquisition(ErrorDetail::Unresolved { subject })
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use axum::{
        Json, Router,
        extract::{Query, State},
        http::{HeaderMap, StatusCode},
        response::{IntoResponse, Response},
        routing::{get, post},
    };
    use rstest::{fixture, rstest};
    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Upstream {
        identities: AtomicUsize,
        exchanges: AtomicUsize,
        status: AtomicUsize,
        response: Mutex<Option<Value>>,
        requests: Mutex<Vec<Value>>,
    }

    struct Harness {
        identity: GcpWorkloadIdentity,
        upstream: Arc<Upstream>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn google(
        State(state): State<Arc<Upstream>>,
        Query(query): Query<HashMap<String, String>>,
        headers: HeaderMap,
    ) -> String {
        assert_eq!(headers.get("metadata-flavor").unwrap(), "Google");
        assert_eq!(query.get("audience").map(String::as_str), Some(API_BASE));
        assert_eq!(query.get("format").map(String::as_str), Some("full"));
        let number = state.identities.fetch_add(1, Ordering::SeqCst) + 1;
        format!("google-identity-{number}")
    }

    async fn exchange(
        State(state): State<Arc<Upstream>>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Response {
        assert!(!headers.contains_key("x-api-key"));
        assert!(!headers.contains_key("authorization"));
        state.requests.lock().await.push(body);
        let number = state.exchanges.fetch_add(1, Ordering::SeqCst) + 1;
        let status = state.status.load(Ordering::SeqCst) as u16;
        if status != 200 {
            return (
                StatusCode::from_u16(status).unwrap(),
                [("location", "/identity")],
                "credential-value",
            )
                .into_response();
        }
        let response = state.response.lock().await.clone().unwrap_or_else(|| {
            json!({
                "access_token": format!("credential-value-{number}"),
                "token_type": "Bearer",
                "expires_in": 3600
            })
        });
        Json(response).into_response()
    }

    #[fixture]
    async fn harness() -> Harness {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let upstream = Arc::new(Upstream {
            status: AtomicUsize::new(200),
            ..Default::default()
        });
        let router = Router::new()
            .route("/identity", get(google))
            .route("/exchange", post(exchange))
            .with_state(upstream.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let mut identity = GcpWorkloadIdentity::new(
            FederationConfig {
                federation_rule_id: "rule".into(),
                organization_id: "organization".into(),
                service_account_id: "account".into(),
                workspace_id: "workspace".into(),
            },
            Client::for_test(),
        );
        identity.metadata_url = format!("{base}/identity");
        identity.exchange_url = format!("{base}/exchange");
        Harness {
            identity,
            upstream,
            task,
        }
    }

    async fn advance(seconds: u64) {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::time::resume();
    }

    #[rstest]
    #[tokio::test]
    async fn concurrent_requests_share_one_exchange(#[future] harness: Harness) {
        let h = harness.await;
        let (one, two, three, four) = tokio::join!(
            h.identity.token(),
            h.identity.token(),
            h.identity.token(),
            h.identity.token()
        );
        assert_eq!(one.as_ref().unwrap(), two.as_ref().unwrap());
        assert_eq!(one.as_ref().unwrap(), three.as_ref().unwrap());
        assert_eq!(one.as_ref().unwrap(), four.as_ref().unwrap());
        assert_eq!(h.upstream.identities.load(Ordering::SeqCst), 1);
        assert_eq!(h.upstream.exchanges.load(Ordering::SeqCst), 1);
        assert_eq!(
            h.upstream.requests.lock().await[0],
            json!({
                "grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
                "assertion": "google-identity-1", "federation_rule_id": "rule",
                "organization_id": "organization", "service_account_id": "account", "workspace_id": "workspace"
            })
        );
    }

    #[rstest]
    #[case::short_lifetime(120, 108)]
    #[case::long_lifetime(3600, 300)]
    #[tokio::test]
    async fn refresh_uses_a_new_google_identity_before_expiry(
        #[future] harness: Harness,
        #[case] lifetime: u64,
        #[case] refresh_after: u64,
    ) {
        let h = harness.await;
        *h.upstream.response.lock().await = Some(
            json!({"access_token":"first-credential","token_type":"Bearer","expires_in":lifetime}),
        );
        assert_eq!(
            h.identity.token().await.unwrap().expose(),
            "first-credential"
        );
        *h.upstream.response.lock().await = Some(
            json!({"access_token":"next-credential","token_type":"Bearer","expires_in":lifetime}),
        );
        advance(refresh_after - 1).await;
        assert_eq!(
            h.identity.token().await.unwrap().expose(),
            "first-credential"
        );
        advance(2).await;
        assert_eq!(
            h.identity.token().await.unwrap().expose(),
            "next-credential"
        );
        assert_eq!(h.upstream.identities.load(Ordering::SeqCst), 2);
        assert_eq!(h.upstream.exchanges.load(Ordering::SeqCst), 2);
        assert_eq!(
            h.upstream.requests.lock().await[1]["assertion"],
            "google-identity-2"
        );
    }

    #[rstest]
    #[case::denied(401)]
    #[case::redirect(302)]
    #[case::unavailable(503)]
    #[tokio::test]
    async fn failed_refresh_is_closed_coalesced_and_can_recover(
        #[future] harness: Harness,
        #[case] status: usize,
    ) {
        let h = harness.await;
        h.identity.token().await.unwrap();
        advance(301).await;
        h.upstream.status.store(status, Ordering::SeqCst);
        let error = h.identity.token().await.unwrap_err();
        assert!(!format!("{error:?}").contains("credential-value"));
        assert!(
            !litellm_error::Report::new(&error)
                .to_string()
                .contains("credential-value")
        );
        assert!(h.identity.token().await.is_err());
        assert_eq!(h.upstream.exchanges.load(Ordering::SeqCst), 2);
        assert_eq!(h.upstream.identities.load(Ordering::SeqCst), 2);
        h.upstream.status.store(200, Ordering::SeqCst);
        advance(2).await;
        assert_eq!(
            h.identity.token().await.unwrap().expose(),
            "credential-value-3"
        );
    }

    #[rstest]
    #[case::empty_token(json!({"access_token":"", "token_type":"Bearer", "expires_in":3600}))]
    #[case::wrong_type(json!({"access_token":"credential-value", "token_type":"wrong", "expires_in":3600}))]
    #[case::expired(json!({"access_token":"credential-value", "token_type":"Bearer", "expires_in":0}))]
    #[case::wrong_lifetime_type(json!({"access_token":"credential-value", "token_type":"Bearer", "expires_in":"credential-value"}))]
    #[case::missing_lifetime(json!({"access_token":"credential-value", "token_type":"Bearer"}))]
    #[case::oversized(json!({"access_token":"credential-value".repeat(MAX_RESPONSE_BYTES), "token_type":"Bearer", "expires_in":3600}))]
    #[tokio::test]
    async fn invalid_exchange_responses_fail_without_exposing_credentials(
        #[future] harness: Harness,
        #[case] response: Value,
    ) {
        let h = harness.await;
        *h.upstream.response.lock().await = Some(response);
        let error = h.identity.token().await.unwrap_err();
        assert!(!format!("{error:?}").contains("credential-value"));
        assert!(
            !litellm_error::Report::new(&error)
                .to_string()
                .contains("credential-value")
        );
    }

    #[rstest]
    #[tokio::test]
    async fn cached_credentials_are_redacted_in_debug(#[future] harness: Harness) {
        let h = harness.await;
        h.identity.token().await.unwrap();
        let debug = format!("{:?}", h.identity);
        assert!(!debug.contains("credential-value"));
        assert!(debug.contains("[REDACTED]"));
    }
}
