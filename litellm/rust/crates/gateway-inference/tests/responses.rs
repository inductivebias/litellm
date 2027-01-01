//! The native Responses adapter is reached through the same gateway router as Messages.
mod support;

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use rstest::rstest;
use serde_json::{Value, json};
use tower::ServiceExt;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

fn answer() -> Value {
    json!({"id":"response-test", "object":"response", "model":"test-model", "status":"completed",
        "output":[{"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":"hello"}]}],
        "usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15,
            "input_tokens_details":{"cached_tokens":4},"output_tokens_details":{"reasoning_tokens":2}}})
}

fn request(body: Value) -> Request<Body> {
    Request::post("/v1/responses")
        .header("content-type", "application/json")
        .header("authorization", "Bearer caller-value")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[rstest]
#[tokio::test]
async fn text_tools_and_usage_survive_the_shared_route(#[values(false, true)] streaming: bool) {
    let upstream = MockServer::start().await;
    let input = json!([
        {"role":"user", "content":"Read the status"},
        {"type":"function_call", "call_id":"call-1", "name":"status", "arguments":"{}"},
        {"type":"function_call_output", "call_id":"call-1", "output":"healthy"}
    ]);
    let body = json!({"model":"public/model", "input":input, "store":false, "stream":streaming,
        "tools":[{"type":"function", "name":"status", "parameters":{"type":"object","properties":{}}}]});
    let mut sent = body.clone();
    sent["model"] = json!("test-model");
    let response = answer();
    let sse = format!(
        "event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}}\n\nevent: response.completed\ndata: {}\n\n",
        json!({"type":"response.completed", "response":response})
    );
    let template = if streaming {
        ResponseTemplate::new(200).set_body_raw(sse.clone(), "text/event-stream")
    } else {
        ResponseTemplate::new(200).set_body_json(response.clone())
    };
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(header("authorization", "Bearer test-key"))
        .and(body_json(sent))
        .respond_with(template)
        .expect(1)
        .mount(&upstream)
        .await;
    let response = support::app("openai/test-model", &format!("{}/v1", upstream.uri()))
        .oneshot(request(body))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    if streaming {
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(to_bytes(response.into_body(), 8192).await.unwrap(), sse);
    } else {
        let response = support::json(response).await;
        assert_eq!(response["output"], answer()["output"]);
        assert_eq!(response["usage"], answer()["usage"]);
    }
    let sent = upstream.received_requests().await.unwrap();
    assert!(!sent[0].headers.contains_key("x-api-key"));
}

#[rstest]
#[case::rate_limited(429, "rate_limit_exceeded")]
#[case::bad_request(400, "invalid_request_error")]
#[tokio::test]
async fn provider_errors_keep_their_status_and_openai_envelope(
    #[case] status: u16,
    #[case] kind: &str,
) {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status).set_body_json(
            json!({"error":{"type":kind, "message":"provider refused", "code":kind}}),
        ))
        .mount(&upstream)
        .await;
    let response = support::app("openai/test-model", &format!("{}/v1", upstream.uri()))
        .oneshot(request(
            json!({"model":"public/model", "input":"hello", "store":false}),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    let body = support::json(response).await;
    assert!(body["error"]["message"].is_string());
    assert!(!body.to_string().contains("test-key"));
}

#[rstest]
#[tokio::test]
async fn responses_respects_sanitized_client_header_forwarding(
    #[values(false, true)] forward: bool,
) {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer()))
        .mount(&upstream)
        .await;
    let mut request = request(json!({"model":"public/model", "input":"hello", "store":false}));
    request
        .headers_mut()
        .insert("x-review-marker", "forwarded".parse().unwrap());
    request
        .headers_mut()
        .insert("x-api-key", "caller-value".parse().unwrap());
    let response = support::app_forwarding_client_headers(
        "openai/test-model",
        &format!("{}/v1", upstream.uri()),
        forward,
    )
    .oneshot(request)
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    let sent = upstream.received_requests().await.unwrap();
    assert_eq!(
        sent[0]
            .headers
            .get("x-review-marker")
            .map(|v| v.to_str().unwrap()),
        forward.then_some("forwarded")
    );
    assert_eq!(sent[0].headers["authorization"], "Bearer test-key");
    assert!(!sent[0].headers.contains_key("x-api-key"));
}

#[rstest]
#[case::missing(json!({"model":"public/model", "store":false}))]
#[case::invalid(json!({"model":"public/model", "input":42, "store":false}))]
#[tokio::test]
async fn invalid_input_is_rejected_before_the_provider_call(#[case] body: Value) {
    let upstream = MockServer::start().await;
    let response = support::app("openai/test-model", &format!("{}/v1", upstream.uri()))
        .oneshot(request(body))
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    assert!(upstream.received_requests().await.unwrap().is_empty());
}
