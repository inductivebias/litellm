use std::convert::Infallible;

use litellm_host::{
    call::{HostedMachine, hosted_call},
    protocol::Protocol,
};
use litellm_llms_types::formats::chat_completions::ChatCompletionsResponse;

use super::{ChatCompletionsRoute, Error, types::ChatCompletionsCall};

pub struct ChatCompletions;

impl Protocol for ChatCompletions {
    type Response = ChatCompletionsResponse;
    type Error = Error;
    type Request = ChatCompletionsCall;
    type HostCall = Infallible;
    type Chunk = bytes::Bytes;
    type StreamHead = super::types::ChatStreamHead;
}

impl ChatCompletionsRoute {
    pub fn machine(
        self,
        call: ChatCompletionsCall,
        options: impl Into<litellm_inference::CallOptions>,
    ) -> HostedMachine<ChatCompletions> {
        let litellm_inference::CallOptions {
            cache: cache_options,
            observers,
        } = options.into();
        hosted_call(
            call,
            observers,
            move |call, _, interceptors, observers| async move {
                self.run(call, cache_options, &interceptors, observers.as_ref())
                    .await
            },
        )
    }
}

impl litellm_inference::caching::Cachable for ChatCompletions {
    const SURFACE: &'static str = "chat_completions";
}

impl litellm_inference::caching::StreamCachable for ChatCompletions {
    const TERMINAL_EVENT: &'static str = "[DONE]";
    fn replay(data: bytes::Bytes) -> Option<litellm_host::call::OutputOf<Self>> {
        Some(litellm_host::call::CallOutput::Stream {
            head: super::types::ChatStreamHead {
                headers: Vec::new(),
            },
            chunks: Box::pin(futures_util::stream::iter([Ok(data)])),
        })
    }
    fn bytes(chunk: &Self::Chunk) -> &[u8] {
        chunk.as_ref()
    }
    fn storable_stream(text: &str) -> bool {
        let Ok(events) = litellm_framer::sse::decode_all(text.as_bytes()) else {
            return false;
        };
        let Some((last, chunks)) = events.split_last() else {
            return false;
        };
        last.data.trim() == Self::TERMINAL_EVENT
            && !chunks.is_empty()
            && chunks.iter().all(|event| {
                serde_json::from_str::<
                    litellm_llms_types::formats::chat_completions::ChatCompletionChunk,
                >(&event.data)
                .is_ok_and(|chunk| !chunk.extra.contains_key("error"))
            })
    }
}
