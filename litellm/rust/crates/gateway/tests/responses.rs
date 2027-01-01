//! Standalone admission for the native OpenAI route; no Python companion.
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use litellm_config::{Config, Environment};
use litellm_gateway::{Admit, AppState, Companion, StoredConfig};
use rstest::rstest;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

fn request(body: Value, authenticated: bool) -> Request<Body> {
    let request = Request::post("/v1/responses").header("content-type", "application/json");
    let request = if authenticated {
        request.header("authorization", "Bearer gateway-value")
    } else {
        request
    };
    request.body(Body::from(body.to_string())).unwrap()
}

#[rstest]
#[case::valid(json!({}), true)]
#[case::url_override(json!({"api_base":"https://disallowed.invalid"}), false)]
#[case::credential_override(json!({"api_key":"caller-value"}), false)]
#[case::fallback(json!({"fallbacks":["claude"]}), false)]
#[case::other_provider(json!({"model":"claude"}), false)]
#[case::stored_history(json!({"previous_response_id":"other-response"}), false)]
#[case::store_on(json!({"store":true}), false)]
#[case::remote_tool(json!({"tools":[{"type":"mcp","server_url":"https://disallowed.invalid"}]}), false)]
#[tokio::test]
async fn only_configured_openai_responses_are_admitted(
    #[case] patch: Value,
    #[case] allowed: bool,
) {
    litellm_gateway::install_crypto_provider();
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id":"response-test", "model":"test-model", "output":[],
            "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}
        })))
        .mount(&upstream)
        .await;
    let config = Config::from_yaml(&format!(
        "model_list:\n  - model_name: codex\n    litellm_params:\n      model: openai/test-model\n      api_key: provider-value\n      api_base: {}/v1\n  - model_name: claude\n    litellm_params:\n      model: anthropic/test-model\n      api_key: provider-value\ngeneral_settings:\n  master_key: gateway-value\n", upstream.uri()
    )).unwrap();
    let state = AppState::build(&config, &Environment::default())
        .await
        .unwrap();
    let admit = Arc::new(Admit::new(
        &config,
        &state,
        StoredConfig::Unused,
        Companion::Alone,
    ));
    let mut body = json!({"model":"codex", "input":"hello", "store":false});
    body.as_object_mut()
        .unwrap()
        .extend(patch.as_object().unwrap().clone());
    let admitted = admit.admit(request(body, true)).await;
    assert_eq!(admitted.is_ok(), allowed, "admission result");
    if let Ok(request) = admitted {
        let response = litellm_gateway::router(state.clone(), &config)
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["usage"]["total_tokens"],
            2
        );
    } else {
        assert!(upstream.received_requests().await.unwrap().is_empty());
    }
    let unsigned = litellm_gateway::router(state.clone(), &config)
        .oneshot(request(
            json!({"model":"codex","input":"hello","store":false}),
            false,
        ))
        .await
        .unwrap();
    assert_eq!(unsigned.status(), 401);
    state.close().await;
}
