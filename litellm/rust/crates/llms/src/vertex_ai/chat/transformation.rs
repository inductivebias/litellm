//! Gemini's Vertex OpenAI wire format, using workload identity and shared chat types.
use litellm_core_utils::decline::Decline;
use litellm_llms_types::formats::chat_completions::{
    ChatCompletionChunk, ChatCompletionsResponse, ChatCompletionsUsage, ChatMessage,
};
use serde_json::{Map, Value, json};

use crate::{
    Error, ErrorDetail,
    base_llm::{
        auth::AuthScheme,
        base_model_iterator::StreamTransformer,
        chat::{
            streaming::{ChatStream, StreamShape, terminated_event_stream},
            transformation::{
                BaseConfig, Headers, ProviderChatRequestData, ProviderChatResponseData,
                ValidatedEnvironment, unsupported_message_content, unsupported_param_names,
            },
        },
    },
};

const PARAMS: &[(&str, &str)] = &[
    ("max_tokens", "max_tokens"),
    ("max_completion_tokens", "max_tokens"),
    ("temperature", "temperature"),
    ("top_p", "top_p"),
    ("stop", "stop"),
    ("tools", "tools"),
    ("tool_choice", "tool_choice"),
    ("parallel_tool_calls", "parallel_tool_calls"),
    ("reasoning_effort", "reasoning_effort"),
    ("response_format", "response_format"),
    ("stream_options", "stream_options"),
    ("metadata", "metadata"),
];
const CONFIG: &[&str] = &["vertex_project", "vertex_location"];

/// Text and local function tools at Google's fixed Vertex Chat Completions endpoint.
pub struct VertexAiChatConfig;
pub const VERTEX_AI_CHAT_CONFIG: VertexAiChatConfig = VertexAiChatConfig;

impl BaseConfig for VertexAiChatConfig {
    fn secret_names(&self) -> Vec<&'static str> {
        Vec::new()
    }

    fn supported_openai_param_mappings(&self) -> &'static [(&'static str, &'static str)] {
        PARAMS
    }

    fn config_params(&self) -> &'static [&'static str] {
        CONFIG
    }

    fn unsupported_reason(
        &self,
        messages: &[ChatMessage],
        params: &Map<String, Value>,
    ) -> Option<Decline> {
        unsupported_param_names(PARAMS, CONFIG, params).or_else(|| {
            messages.iter().find_map(|message| {
                if message.role == "assistant"
                    && message.content.is_none()
                    && message
                        .extra
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .is_some_and(|calls| !calls.is_empty())
                {
                    return None;
                }
                unsupported_message_content(message.content.as_ref())
            })
        })
    }

    fn validate_environment(
        &self,
        headers: Headers,
        api_key: Option<&str>,
        _: &str,
        _: &Map<String, Value>,
        _: &dyn Fn(&str) -> Option<String>,
    ) -> Result<ValidatedEnvironment, Error> {
        if api_key.is_some()
            || headers.iter().any(|(name, _)| {
                matches!(
                    name.to_ascii_lowercase().as_str(),
                    "authorization" | "x-goog-api-key" | "x-goog-user-project"
                )
            })
        {
            return Err(Error::InvalidRequest(ErrorDetail::Expected {
                subject: "Vertex credentials",
                expected: "gateway workload identity only",
            }));
        }
        Ok(ValidatedEnvironment {
            headers,
            auth: AuthScheme::GcpMetadata,
        })
    }

    fn get_complete_url(
        &self,
        api_base: Option<&str>,
        _: &str,
        params: &Map<String, Value>,
        _: &dyn Fn(&str) -> Option<String>,
    ) -> Result<String, Error> {
        if api_base.is_some() {
            return Err(Error::InvalidRequest(ErrorDetail::Expected {
                subject: "Vertex endpoint",
                expected: "the fixed Google endpoint",
            }));
        }
        let project = segment(params, "vertex_project")?;
        let location = segment(params, "vertex_location")?;
        Ok(format!(
            "https://aiplatform.googleapis.com/v1/projects/{project}/locations/{location}/endpoints/openapi/chat/completions"
        ))
    }

    fn transform_request(
        &self,
        model: &str,
        messages: Vec<ChatMessage>,
        params: Map<String, Value>,
    ) -> Result<ProviderChatRequestData, Error> {
        let mut body: Map<String, Value> = params
            .into_iter()
            .filter(|(name, _)| !CONFIG.contains(&name.as_str()) && name != "metadata")
            .collect();
        body.insert("model".into(), json!(format!("google/{model}")));
        body.insert("messages".into(), json!(messages));
        if body.get("stream") == Some(&Value::Bool(true)) {
            body.insert("stream_options".into(), json!({"include_usage":true}));
        }
        Ok(ProviderChatRequestData {
            body: Value::Object(body),
            stream_shape: Default::default(),
        })
    }

    fn transform_response(
        &self,
        _: &str,
        response: ProviderChatResponseData,
    ) -> Result<ChatCompletionsResponse, Error> {
        let mut response: ChatCompletionsResponse = serde_json::from_value(response.body)
            .map_err(|e| Error::InvalidResponse(ErrorDetail::invalid("Gemini chat response", e)))?;
        normalize_usage(&mut response.usage)?;
        Ok(response)
    }

    fn model_response_iterator(&self, _: StreamShape) -> Option<ChatStream> {
        Some(ChatStream::new(terminated_event_stream, GeminiStream))
    }
}

fn segment<'a>(params: &'a Map<String, Value>, key: &'static str) -> Result<&'a str, Error> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        .ok_or(Error::InvalidRequest(ErrorDetail::Expected {
            subject: key,
            expected: "a nonempty Google project or location identifier",
        }))
}

fn normalize_usage(usage: &mut ChatCompletionsUsage) -> Result<(), Error> {
    let reasoning = usage
        .completion_tokens_details
        .as_ref()
        .and_then(|d| d.reasoning_tokens)
        .unwrap_or(0);
    let output = usage.total_tokens.checked_sub(usage.prompt_tokens);
    if output == Some(usage.completion_tokens) {
        return Ok(());
    }
    if let Some(output) = output
        && Some(output) == usage.completion_tokens.checked_add(reasoning)
    {
        usage.completion_tokens = output;
        return Ok(());
    }
    Err(Error::InvalidResponse(ErrorDetail::Expected {
        subject: "Gemini usage",
        expected: "consistent input, output, reasoning, and total counts",
    }))
}

struct GeminiStream;
impl StreamTransformer for GeminiStream {
    type Input = ChatCompletionChunk;
    type Output = ChatCompletionChunk;
    type Error = Error;
    fn transform(&mut self, mut chunk: Self::Input) -> Result<Vec<Self::Output>, Error> {
        if let Some(usage) = &mut chunk.usage {
            normalize_usage(usage)?;
        }
        Ok(vec![chunk])
    }
    fn finish(&mut self) -> Result<Vec<Self::Output>, Error> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use futures_util::{StreamExt, TryStreamExt, stream};
    use rstest::rstest;

    #[rstest]
    fn streaming_request_preserves_tool_history_and_requests_usage() {
        let messages: Vec<ChatMessage> = serde_json::from_value(json!([
            {"role":"assistant","tool_calls":[{"id":"call-1","type":"function","function":{"name":"status","arguments":"{}"},"extra_content":{"google":{"thought_signature":"opaque"}}}]},
            {"role":"tool","tool_call_id":"call-1","content":"healthy"}
        ])).unwrap();
        let params = json!({"stream":true,"reasoning_effort":"low","vertex_project":"test-project","vertex_location":"global","metadata":{"user_id":"verified"}}).as_object().unwrap().clone();
        assert!(
            VERTEX_AI_CHAT_CONFIG
                .unsupported_reason(&messages, &params)
                .is_none()
        );
        let request = VERTEX_AI_CHAT_CONFIG
            .transform_request("gemini-test", messages, params)
            .unwrap();
        assert_eq!(request.body["stream_options"]["include_usage"], true);
        assert_eq!(
            request.body["messages"][0]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "opaque"
        );
        assert!(request.body.get("vertex_project").is_none());
        assert!(request.body.get("metadata").is_none());
    }

    #[rstest]
    fn unary_response_keeps_tool_signatures() {
        let response = VERTEX_AI_CHAT_CONFIG.transform_response("gemini-test", ProviderChatResponseData { body:json!({
            "id":"chat-1","created":1,"model":"google/gemini-test","choices":[{"index":0,"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"call-1","type":"function","function":{"name":"status","arguments":"{}"},"extra_content":{"google":{"thought_signature":"opaque"}}}]}}],
            "usage":{"prompt_tokens":4,"completion_tokens":1,"total_tokens":5}
        }) }).unwrap();
        assert_eq!(
            response.choices[0].message.extra["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "opaque"
        );
        assert_eq!(response.extra["id"], "chat-1");
    }

    #[rstest]
    #[case::separate_reasoning(1, 65, 70, 66)]
    #[case::included_reasoning(66, 65, 70, 66)]
    #[case::no_reasoning(1, 0, 5, 1)]
    fn billed_output_includes_reasoning_once(
        #[case] visible: u64,
        #[case] reasoning: u64,
        #[case] total: u64,
        #[case] expected: u64,
    ) {
        let mut usage: ChatCompletionsUsage = serde_json::from_value(json!({
            "prompt_tokens":4,"completion_tokens":visible,"total_tokens":total,
            "completion_tokens_details":{"reasoning_tokens":reasoning}
        }))
        .unwrap();
        normalize_usage(&mut usage).unwrap();
        assert_eq!(usage.completion_tokens, expected);
        assert_eq!(
            usage.prompt_tokens + usage.completion_tokens,
            usage.total_tokens
        );
    }

    #[rstest]
    #[case::slash("other/project")]
    #[case::query("project?key=value")]
    #[case::empty("")]
    fn configuration_cannot_change_the_destination(#[case] project: &str) {
        assert!(
            VERTEX_AI_CHAT_CONFIG
                .get_complete_url(
                    None,
                    "model",
                    json!({"vertex_project":project,"vertex_location":"global"})
                        .as_object()
                        .unwrap(),
                    &|_| None
                )
                .is_err()
        );
    }

    #[rstest]
    #[tokio::test]
    async fn streaming_preserves_tool_signatures_and_counts_reasoning() {
        let event = json!({"id":"c","choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"id":"call-1","type":"function","function":{"name":"status","arguments":"{}"},
            "extra_content":{"google":{"thought_signature":"opaque-signature"}}
        }]}}],"usage":{"prompt_tokens":4,"completion_tokens":1,"total_tokens":70,"completion_tokens_details":{"reasoning_tokens":65}}});
        let wire = format!("data: {event}\n\ndata: [DONE]\n\n");
        let chunks = VERTEX_AI_CHAT_CONFIG
            .model_response_iterator(Default::default())
            .unwrap()
            .run(
                stream::iter(
                    wire.as_bytes()
                        .chunks(1)
                        .map(Bytes::copy_from_slice)
                        .map(Ok)
                        .collect::<Vec<_>>(),
                )
                .boxed(),
            )
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert_eq!(
            chunks[0].choices[0].delta.tool_calls.as_ref().unwrap()[0].extra["extra_content"]["google"]
                ["thought_signature"],
            "opaque-signature"
        );
        assert_eq!(chunks[0].usage.as_ref().unwrap().completion_tokens, 66);
    }

    #[rstest]
    #[tokio::test]
    async fn a_truncated_stream_is_not_a_success() {
        let stream = stream::iter([Ok(Bytes::from_static(b"data: {\"choices\":[]}\n\n"))]).boxed();
        assert!(
            VERTEX_AI_CHAT_CONFIG
                .model_response_iterator(Default::default())
                .unwrap()
                .run(stream)
                .try_collect::<Vec<_>>()
                .await
                .is_err()
        );
    }
}
