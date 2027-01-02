//! Chat Completions over the shared router, inference machine, and usage lifecycle.
use crate::{
    CallType, Checked, Error, Gateway, JsonObject,
    error::ErrorFormat,
    model_restamp::{NamesModel, ReportedModel, Stamp},
    record::{self, Recorder},
    routing::{self, Host, Prompt, RouteAttempt, RouteChunks},
    serve::{self, Endpoint},
    stream_event::{Counts, Kind, Reading},
    stream_outcome::{self, RouteOutput, Streamed},
};
use axum::{Json, body::Bytes, response::Response};
use litellm_host_http::Sse;
use litellm_inference_chat::{
    route::ChatCompletions,
    types::{ChatCompletionsCall, ClientSideCredentials, DropParams, OptionalParams},
};
use litellm_llms_types::formats::chat_completions::{
    ChatCompletionChunk, ChatCompletionsResponse, ChatCompletionsUsage,
};
use litellm_router_core::{Attempt, Op};
use serde_json::{Map, Value};
use std::time::Duration;

pub async fn create<H: Host>(Checked { call, body }: Checked<H, JsonObject>) -> Response {
    if let Ok(JsonObject(body)) = &body {
        record::write(|entries| {
            entries.logged_request.record_openai_body(
                body,
                "messages",
                call.gateway.max_base64_length_for_logging,
            )
        });
    }
    serve::run(&call, body.map(|JsonObject(body)| body), |body| {
        Ok(ChatAttempt {
            gateway: &call.gateway,
            body,
            forwarded_headers: call.forwarded_headers.as_ref(),
        })
    })
    .await
}

/// One routing attempt through the existing Chat Completions machine.
struct ChatAttempt<'a, H> {
    gateway: &'a Gateway<H>,
    body: Map<String, Value>,
    forwarded_headers: Option<&'a Map<String, Value>>,
}

impl<H: Host> Endpoint for ChatAttempt<'_, H> {
    const CALL_TYPE: CallType = CallType::Acompletion;
    const OP: Op = Op::COMPLETION;
    const PATH: &'static str = "/v1/chat/completions";
    const ERRORS: ErrorFormat = ErrorFormat::OpenAi;
    fn usage(counts: Counts) -> Option<ChatCompletionsUsage> {
        (counts.input_tokens.is_some() && counts.output_tokens.is_some())
            .then(|| counts.messages_usage())
    }
    fn response_id(output: &Self::Output) -> Option<String> {
        match output {
            RouteOutput::Complete(r) => r.extra.get("id")?.as_str().map(str::to_owned),
            _ => None,
        }
    }
    fn configured_timeout<G: Host>(gateway: &Gateway<G>, _: &str) -> Option<Duration> {
        gateway.messages_settings.request_timeout()
    }
    fn keep_output(output: &Self::Output) {
        if let RouteOutput::Complete(response) = output {
            record::write(|entries| entries.served_response = serde_json::to_value(response).ok());
        }
    }
    fn render(output: Self::Output, reported: ReportedModel<'_>) -> Result<Response, Error> {
        let encoder = Sse::<ChatCompletions, _, _>::new(Json, |error| {
            Bytes::from(Error::from(error).chat_sse_frame())
        });
        Ok(litellm_host_http::render(
            encoder,
            stream_outcome::bytes(reported.restamp(output, stamp)),
        )?)
    }
}

impl<H: Host> RouteAttempt for ChatAttempt<'_, H> {
    type Output = Streamed<ChatCompletions>;
    fn prompt(&self) -> Option<Prompt<'_>> {
        Some(Prompt::Chat(&self.body))
    }
    async fn run(&self, attempt: &Attempt) -> Result<Self::Output, Error> {
        let deployment = &attempt.deployment;
        let mut body = routing::attempt_body(&self.body, attempt);
        let messages = body.remove("messages").unwrap_or(Value::Null);
        body.remove("model");
        let vertex = &deployment.params.vertex;
        if let Some(project) = &vertex.vertex_project {
            body.insert("vertex_project".into(), project.clone().into());
        }
        if let Some(location) = &vertex.vertex_location {
            body.insert("vertex_location".into(), location.clone().into());
        }
        let call = ChatCompletionsCall {
            model: deployment.params.model.clone(),
            messages,
            optional_params: OptionalParams::OpenAi {
                params: body,
                client_side: ClientSideCredentials::Only(
                    vec!["vertex_project".into(), "vertex_location".into()].into_boxed_slice(),
                ),
                drop_params: DropParams::Off,
            },
            api_key: routing::api_key(deployment),
            api_base: deployment.params.api_base.clone(),
            custom_llm_provider: deployment.params.custom_llm_provider.clone(),
            extra_headers: self.forwarded_headers.cloned(),
            timeout: routing::timeout(
                deployment,
                attempt.timeout,
                Self::is_streaming(&self.body),
                self.gateway.messages_settings.request_timeout(),
            ),
        };
        let output = litellm_host_http::run(
            self.gateway.chat.clone().machine(call, None),
            (),
            Recorder,
            None,
        )
        .await?;
        let mut output = stream_outcome::observed(output, read_event, |head| head.headers.clone());
        if let Some(chunks) = output.stream_chunks() {
            chunks.require_end(litellm_host_http::Error::Protocol);
        }
        Ok(output)
    }
    fn counts(output: &Self::Output) -> Option<Counts> {
        match output {
            RouteOutput::Complete(r) => counts(&r.usage),
            _ => None,
        }
    }
    fn stream_chunks(output: &mut Self::Output) -> Option<&mut RouteChunks> {
        output.stream_chunks()
    }
    fn stream_response_id(data: &str) -> Option<String> {
        serde_json::from_str::<ChatCompletionChunk>(data).ok()?.id
    }
    fn keep_event(data: &str) {
        if let Ok(event) = serde_json::from_str::<ChatCompletionChunk>(data)
            && event.usage.is_some()
        {
            record::write(|entries| entries.served_response = serde_json::to_value(event).ok());
        }
    }
}

impl NamesModel for ChatCompletionsResponse {
    fn naming(self, model: &str) -> Self {
        Self {
            model: model.to_owned(),
            ..self
        }
    }
}
fn stamp(data: &str, model: &str) -> Stamp {
    let Ok(mut chunk) = serde_json::from_str::<ChatCompletionChunk>(data) else {
        return Stamp::Later;
    };
    chunk.model = Some(model.to_owned());
    Stamp::Again(serde_json::to_string(&chunk).unwrap_or_else(|_| data.to_owned()))
}
fn counts(usage: &ChatCompletionsUsage) -> Option<Counts> {
    let cached = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|d| d.cached_tokens)
        .unwrap_or(0);
    Some(Counts {
        input_tokens: Some(usage.prompt_tokens.checked_sub(cached)?),
        output_tokens: Some(usage.completion_tokens),
        cache_read_input_tokens: Some(cached),
        cache_creation_input_tokens: Some(0),
        reasoning_tokens: usage
            .completion_tokens_details
            .as_ref()
            .and_then(|d| d.reasoning_tokens),
    })
}
fn read_event(data: &str) -> Reading {
    if data.trim() == "[DONE]" {
        return Reading::of(Kind::Finished);
    }
    let Ok(chunk) = serde_json::from_str::<ChatCompletionChunk>(data) else {
        return Reading::of(Kind::Failed {
            status: 502,
            data: data.to_owned(),
        });
    };
    if chunk.extra.contains_key("error") {
        return Reading::of(Kind::Failed {
            status: 502,
            data: data.to_owned(),
        });
    }
    let content = chunk.choices.iter().any(|c| {
        c.delta.tool_calls.is_some()
            || c.delta.content.as_ref().is_some_and(|s| !s.is_empty())
            || c.delta
                .reasoning_content
                .as_ref()
                .is_some_and(|s| !s.is_empty())
    });
    Reading {
        kind: if content {
            Kind::Content
        } else {
            Kind::Lifecycle
        },
        usage: chunk.usage.as_ref().and_then(counts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    #[rstest]
    fn usage_and_reasoning_survive_the_shared_charge_format() {
        let usage:ChatCompletionsUsage=serde_json::from_value(json!({"prompt_tokens":10,"completion_tokens":66,"total_tokens":76,"prompt_tokens_details":{"cached_tokens":4},"completion_tokens_details":{"reasoning_tokens":65}})).unwrap();
        let charged = counts(&usage).unwrap().messages_usage();
        assert_eq!(charged.total_tokens, 76);
        assert_eq!(
            charged.prompt_tokens_details.unwrap().cached_tokens,
            Some(4)
        );
        assert_eq!(
            charged.completion_tokens_details.unwrap().reasoning_tokens,
            Some(65)
        );
    }

    #[rstest]
    fn a_finish_reason_does_not_replace_the_transport_end_marker() {
        let final_usage = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":4,"completion_tokens":66,"total_tokens":70}});
        let read = read_event(&final_usage.to_string());
        assert_eq!(read.kind, Kind::Lifecycle);
        assert_eq!(read.usage.unwrap().total(), 70);
        assert_eq!(read_event("[DONE]").kind, Kind::Finished);
    }
}
