# OpenCode restricted gateway validation

The [real-server qualification](OPENCODE_SERVER_VALIDATION.md) records 32 passing checks on an existing GKE services node, including live Claude text, streaming, tools, and streamed tools. The runtime contained no Python, and all temporary pods were removed.

## Bedrock update: policy v2

The Bedrock change is based on branch commit `3c032f071b754f6dd3ffe534fe70e448e6cf3732`. Its audit policy is `opencode-restricted-v2`: OpenAI, Anthropic, and configured Claude models on approved Bedrock runtime endpoints; Gemini remains disabled. The [policy document](OPENCODE_SECURITY.md) includes the supported authentication modes and example configuration.

| Check | Result |
| --- | --- |
| Standalone binary build | Passed |
| AWS authentication library | 173 passed; one existing live AWS test ignored |
| HTTP transport library | 242 passed |
| Bedrock Messages adapter fixtures | 185 passed |
| Complete gateway library tests | 1,344 passed |
| Standalone process tests | 19 passed |
| Full workspace Clippy, production and test/bench passes | Passed |
| Policy audit output | Bedrock enabled in 20 explicit regions; custom URLs, fallbacks, credential discovery disabled |

The five listed test suites total 1,963 passing tests. Commands from `litellm/rust`:

```sh
cargo test --locked -p litellm-auth-aws -p litellm-http --lib
cargo test --locked -p litellm-llms --lib bedrock::messages
cargo test --locked -p litellm-gateway --lib -- --test-threads=8
cargo test --locked -p litellm-gateway --bin litellm-gateway process::tests
```

The required lint command, `make lint-rust-clippy`, also passed from the repository root.

Before this change, the standalone binary refused a `bedrock/us.anthropic.claude-sonnet-4-6` deployment at startup. With the change, the same deployment starts with `aws_region_name: us-east-1` and reaches the approved AWS runtime for JSON and streaming requests. The probes used obvious dummy credentials:

| Authentication | JSON request | Streaming request |
| --- | --- | --- |
| Bearer token through `api_key` | AWS 403, invalid API-key format | AWS 403, invalid API-key format |
| Explicit access/secret keys in deployment | AWS 403, invalid security token | AWS 403, invalid security token |
| Access/secret keys from environment | AWS 403, invalid security token | AWS 403, invalid security token |
| No keys | Local 500, credential discovery disabled | Local 500, credential discovery disabled |

These checks prove admission, request construction, signed/bearer transport, and fail-closed authentication behavior. They do **not** prove successful Bedrock generation: no AWS credentials were available. The existing live AWS generation test remains unexecuted. Adapter fixture tests cover the successful response transformations separately.

Live direct Claude text, SSE streaming, and custom tool requests still returned 200 after the Bedrock change. Both health probes returned 200. Unauthenticated requests, unknown/Gemini models, and URL/fallback/metadata overrides remained refused. The arbitrary URL startup probe observed zero requests at the unapproved receiver. The existing OpenAI Chat Completions route still returns 501.

## Original restriction baseline

The original checks below cover product commit `bc3a4910c85e292dd26e0f168882c22f60ecc08b`, based on upstream commit `9f6ea12a6a10792381a438e891a20801d9e79203`. This branch intentionally keeps that reviewed base. The fork's default branch contains newer upstream changes that are not part of this build.

## Build and tests

Run from `litellm/rust` with the pinned Rust toolchain:

```sh
cargo build --locked -p litellm-gateway --bin litellm-gateway
cargo test --locked -p litellm-http --lib
cargo test --locked -p litellm-gateway --lib -- --test-threads=8
cargo test --locked -p litellm-gateway --bin litellm-gateway process::tests
./target/debug/litellm-gateway --print-egress-policy
```

| Check | Result |
| --- | --- |
| Standalone binary build | Passed |
| HTTP library tests | 223 passed |
| Complete gateway library tests | 1,319 passed |
| Standalone process tests | 19 passed |
| Full workspace Clippy, production and test/bench passes | Passed |
| Policy audit output | Default deny; OpenAI/Anthropic only; Gemini disabled |

The two-pass lint command is `make lint-rust-clippy` from the repository root. Follow-up edits only remove redundant conversions inside two test modules and add this report; they do not change the runtime code covered by the live proof.

These counts are the suites listed above, not the entire upstream workspace's runtime test suite. Upstream remote-catalog tests are excluded because that integration is disabled; the gateway policy tests instead verify that remote catalog configuration is rejected. Tests for other intentionally disabled features now expect refusal.

## Live checks

The server ran on an ephemeral loopback port with a generated master key. Provider keys were supplied through `ANTHROPIC_API_KEY` and `OPENAI_API_KEY` environment references. No credential values were written into test receipts or committed files.

The configured provider models were `anthropic/claude-sonnet-5-6` and `openai/gpt-6.2-sol`.

| Request | Result |
| --- | --- |
| GET `/health/liveliness` | 200 |
| GET `/health/readiness` | 200 |
| Claude Messages, JSON response | 200; text and usage returned |
| Claude Messages, SSE stream | 200; content and terminal `message_stop` event |
| Claude Messages, custom tool | 200; `tool_use` returned |
| Messages without a credential | Refused, 501 `credential` |
| Unknown or Gemini model | Refused, 501 `model` |
| Request `api_base`, fallback, or metadata routing override | Refused, 501 `body` |
| OpenAI `/v1/chat/completions` | 501 `route`; upstream endpoint remains unimplemented |

The existing standalone admission layer uses 501 for refused requests. These tests verify refusal; they do not claim standard 401/400 status mapping.

Before restriction, a configured custom URL successfully sent one request to a local test receiver and returned 200. With the restricted binary, the same configuration prevented startup and the receiver observed zero requests. The dummy provider credential for this probe was an obvious local test marker, never a real provider key.

## Scope and remaining work

Claude text, streaming, tools, health probes, and the restriction controls were exercised through the standalone binary. The OpenCode interactive client flow, native OpenAI gateway endpoints, IAP login, and durable accounting from the server plan remain separate work. No cluster or network policy was deployed during this validation.

This policy applies to the standalone Rust gateway. The retained Python package and separately constructed library hosts are outside that guarantee. PostgreSQL and Redis use separate transports. Deployment must constrain those connections and enforce default-deny egress outside the process; Cloud NAT alone is not an allowlist. See [the policy](OPENCODE_SECURITY.md).
