//! OpenAI Responses through the gateway's shared router and call lifecycle.

use axum::{Json, body::Bytes, response::Response};
use litellm_host_http::Sse;
use litellm_inference_responses::{route::Responses, types::ResponsesCall};
use litellm_llms_types::formats::{
    chat_completions::ChatCompletionsUsage,
    responses::{
        ResponsesApiResponse,
        streaming::{ResponsesEventType, ResponsesStreamEvent},
    },
};
use litellm_router_core::{Attempt, Op};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::time::Duration;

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

pub async fn create<H: Host>(Checked { call, body }: Checked<H, JsonObject>) -> Response {
    if let Ok(JsonObject(body)) = &body {
        record::write(|entries| {
            entries.logged_request.record_openai_body(
                body,
                "input",
                call.gateway.max_base64_length_for_logging,
            )
        });
    }
    serve::run(&call, body.map(|JsonObject(body)| body), |body| {
        Ok(ResponsesAttempt {
            gateway: &call.gateway,
            body,
            forwarded_headers: call.forwarded_headers.as_ref(),
        })
    })
    .await
}

/// One Responses request, executed against each deployment the router selects.
struct ResponsesAttempt<'a, H> {
    gateway: &'a Gateway<H>,
    body: Map<String, Value>,
    forwarded_headers: Option<&'a Map<String, Value>>,
}

impl<H: Host> Endpoint for ResponsesAttempt<'_, H> {
    const CALL_TYPE: CallType = CallType::Aresponses;
    const OP: Op = Op::RESPONSES;
    const PATH: &'static str = "/v1/responses";
    const ERRORS: ErrorFormat = ErrorFormat::OpenAi;

    fn usage(counts: Counts) -> Option<ChatCompletionsUsage> {
        // Responses reports counts only at the end. A disconnected stream without that
        // event has unknown usage, not a measured zero-token answer.
        (counts.input_tokens.is_some() && counts.output_tokens.is_some())
            .then(|| counts.messages_usage())
    }

    fn response_id(output: &Self::Output) -> Option<String> {
        match output {
            RouteOutput::Complete(response) => Some(response.id.clone()),
            RouteOutput::Stream { .. } => None,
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
        let encoder = Sse::<Responses, _, _>::new(Json, |error| {
            Bytes::from(Error::from(error).responses_sse_frame())
        });
        Ok(litellm_host_http::render(
            encoder,
            stream_outcome::bytes(reported.restamp(output, response_created)),
        )?)
    }
}

impl<H: Host> RouteAttempt for ResponsesAttempt<'_, H> {
    type Output = Streamed<Responses>;

    fn prompt(&self) -> Option<Prompt<'_>> {
        Some(Prompt::Responses(&self.body))
    }

    async fn run(&self, attempt: &Attempt) -> Result<Self::Output, Error> {
        let deployment = &attempt.deployment;
        let mut body = routing::attempt_body(&self.body, attempt);
        let input = body.remove("input").unwrap_or(Value::Null);
        body.remove("model");
        let call = ResponsesCall {
            model: deployment.params.model.clone(),
            input,
            optional_params: body,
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
        let machine = self.gateway.responses.clone().machine(call, None);
        let output = litellm_host_http::run(machine, (), Recorder, None).await?;
        let mut output = stream_outcome::observed(output, read_event, |head| head.headers.clone());
        if let Some(chunks) = output.stream_chunks() {
            chunks.require_end(litellm_host_http::Error::Protocol);
        }
        Ok(output)
    }

    fn counts(output: &Self::Output) -> Option<Counts> {
        match output {
            RouteOutput::Complete(response) => usage(response.extra.get("usage")?),
            RouteOutput::Stream { .. } => None,
        }
    }

    fn stream_chunks(output: &mut Self::Output) -> Option<&mut RouteChunks> {
        output.stream_chunks()
    }

    fn stream_response_id(data: &str) -> Option<String> {
        let event: ResponsesStreamEvent = serde_json::from_str(data).ok()?;
        event
            .data
            .get("response")?
            .get("id")?
            .as_str()
            .map(str::to_owned)
    }

    fn keep_event(data: &str) {
        let Ok(event) = serde_json::from_str::<ResponsesStreamEvent>(data) else {
            return;
        };
        if matches!(
            event.event_type,
            ResponsesEventType::ResponseCompleted | ResponsesEventType::ResponseIncomplete
        ) {
            record::write(|entries| entries.served_response = event.data.get("response").cloned());
        }
    }
}

impl NamesModel for ResponsesApiResponse {
    fn naming(self, model: &str) -> Self {
        Self {
            model: model.to_owned(),
            ..self
        }
    }
}

fn response_created(data: &str, model: &str) -> Stamp {
    let Ok(mut event) = serde_json::from_str::<ResponsesStreamEvent>(data) else {
        return Stamp::Later;
    };
    if event.event_type != ResponsesEventType::ResponseCreated {
        return Stamp::Later;
    }
    let Some(response) = event
        .data
        .get_mut("response")
        .and_then(Value::as_object_mut)
    else {
        return Stamp::Never;
    };
    response.insert("model".into(), model.into());
    Stamp::Now(serde_json::to_string(&event).unwrap_or_else(|_| data.to_owned()))
}

/// Provider counts; cached input is already included in input_tokens.
#[derive(Deserialize)]
struct Usage {
    input_tokens: u64,
    output_tokens: u64,
    #[serde(default)]
    input_tokens_details: InputDetails,
}

/// Cache counts carried by an OpenAI Responses usage object.
#[derive(Default, Deserialize)]
struct InputDetails {
    #[serde(default)]
    cached_tokens: u64,
    #[serde(default)]
    cache_write_tokens: u64,
}

fn usage(value: &Value) -> Option<Counts> {
    let used = Usage::deserialize(value).ok()?;
    let details = used.input_tokens_details;
    let uncached = used
        .input_tokens
        .checked_sub(details.cached_tokens)?
        .checked_sub(details.cache_write_tokens)?;
    Some(Counts {
        input_tokens: Some(uncached),
        output_tokens: Some(used.output_tokens),
        cache_read_input_tokens: Some(details.cached_tokens),
        cache_creation_input_tokens: Some(details.cache_write_tokens),
        reasoning_tokens: None,
    })
}

fn read_event(data: &str) -> Reading {
    let Ok(event) = serde_json::from_str::<ResponsesStreamEvent>(data) else {
        return Reading::of(Kind::Content);
    };
    use ResponsesEventType as Event;
    match event.event_type {
        Event::ResponseCreated | Event::ResponseQueued | Event::ResponseInProgress => {
            Reading::lifecycle(None::<Counts>)
        }
        Event::ResponseCompleted | Event::ResponseIncomplete => Reading {
            kind: Kind::Finished,
            usage: event
                .data
                .get("response")
                .and_then(|response| usage(response.get("usage")?)),
        },
        Event::ResponseFailed | Event::Error => {
            let error = event
                .data
                .get("response")
                .and_then(|response| response.get("error"));
            let code = error
                .and_then(|error| error.get("code"))
                .or_else(|| event.data.get("code"))
                .and_then(Value::as_str);
            let status = match code {
                Some("rate_limit_exceeded" | "insufficient_quota") => 429,
                Some("invalid_api_key" | "authentication_error") => 401,
                Some("permission_denied") => 403,
                Some("invalid_request_error" | "context_length_exceeded" | "invalid_prompt") => 400,
                _ => 500,
            };
            Reading::of(Kind::Failed {
                status,
                data: data.to_owned(),
            })
        }
        _ => Reading::of(Kind::Content),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    #[rstest]
    #[case::cached_input(json!({"input_tokens":10,"output_tokens":5,"input_tokens_details":{"cached_tokens":4}}), Some(15))]
    #[case::uncached_input(json!({"input_tokens":10,"output_tokens":5}), Some(15))]
    #[case::invalid_counts(json!({"input_tokens":2,"output_tokens":5,"input_tokens_details":{"cached_tokens":4}}), None)]
    #[case::missing_usage(json!({}), None)]
    fn cache_counts_are_not_counted_twice(#[case] reported: Value, #[case] total: Option<u64>) {
        assert_eq!(
            usage(&reported).map(|counts| counts.messages_usage().total_tokens),
            total
        );
    }
}
