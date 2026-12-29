# OpenCode restricted gateway validation

The runtime checks below cover product commit `bc3a4910c85e292dd26e0f168882c22f60ecc08b`, based on upstream commit `9f6ea12a6a10792381a438e891a20801d9e79203`. This branch intentionally keeps that reviewed base. The fork's default branch contains newer upstream changes that are not part of this build.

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
