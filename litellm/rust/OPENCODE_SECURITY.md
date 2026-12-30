# Restricted OpenCode gateway

The `litellm-gateway` binary is restricted to configured `openai/`, `anthropic/`, and Claude `bedrock/` models. Gemini and Vertex inference are disabled, even if credentials are present. Every model must have an explicit provider and a concrete model name. Unknown providers, wildcard models, custom endpoints, aliases, and fallback configuration prevent startup or a config reload.

Build and inspect the policy from this directory.

```sh
cargo build --locked -p litellm-gateway --bin litellm-gateway
./target/debug/litellm-gateway --print-egress-policy
```

`crates/gateway/src/restrictions.rs` validates startup, reloads, and request routing controls. `crates/http/src/egress.rs` checks the final URL, method, path, and Host header immediately before an outbound request. The gateway creates restricted HTTP pools for config loading and serving. There is no environment or YAML setting that turns the restriction off. The shared libraries retain upstream compatibility for other hosts, so this guarantee applies to the standalone gateway binary, not the Python package or a separately written host.

The policy permits HTTPS on port 443 to the direct OpenAI and Anthropic endpoints for the listed inference operations. Required Google operations are limited to OAuth token exchange, STS token exchange, public verification keys, and Secret Manager version access. Workload identity metadata uses the exact `metadata.google.internal` host and the listed read paths. There is no Google wildcard. IAM must separately restrict the projects, secrets, and identities the workload can use.

Bedrock permits only `POST /model/{model}/invoke` and `POST /model/{model}/invoke-with-response-stream` on `bedrock-runtime.{region}.amazonaws.com`, over HTTPS port 443. The compiled region list is visible in `--print-egress-policy`; it follows the standard runtime endpoints in the [AWS endpoint reference](https://docs.aws.amazon.com/general/latest/gr/bedrock.html). Each deployment must explicitly set an approved `aws_region_name`. Model IDs must start with `anthropic.claude-`, optionally preceded by `us.`, `eu.`, `apac.`, or `global.` for AWS-managed inference profiles. Those profiles may route inference across AWS regions; use a direct model ID and AWS IAM restrictions when regional residency matters. Custom ARNs, other model families, Mantle, control-plane APIs, S3, and AWS STS remain blocked.

Bedrock authentication accepts a [Bedrock bearer token](https://docs.aws.amazon.com/bedrock/latest/userguide/api-keys-use.html) through `api_key` or `AWS_BEARER_TOKEN_BEDROCK`, or explicit access/secret keys with an optional session token. Keys may come from the deployment's `aws_access_key_id`, `aws_secret_access_key`, and `aws_session_token` parameters or their standard uppercase environment variables. The gateway installs an AWS credential service that cannot load SDK profiles, execute credential processes, query instance/container metadata, assume roles, or federate identity. Missing keys fail closed; they never trigger credential discovery. Rotate temporary credentials externally. URL overrides in YAML and known AWS endpoint environment variables prevent startup. SigV4's explicit Host header is accepted only when it exactly matches the approved request destination.

Example Bedrock deployment, with secrets supplied through the environment:

```yaml
model_list:
  - model_name: bedrock-claude
    litellm_params:
      model: bedrock/us.anthropic.claude-sonnet-4-6
      aws_region_name: us-east-1
      api_key: os.environ/AWS_BEARER_TOKEN_BEDROCK
general_settings:
  master_key: os.environ/LITELLM_MASTER_KEY
```

For explicit AWS-key authentication, omit `api_key` and supply the access/secret keys and optional session token. AWS model access and IAM permissions are still required. This enables Claude Messages through Bedrock; it does not add other native gateway API formats.

The checked client owns request execution. Building, cloning, or modifying a request does not skip the final check. Restricted clients reject custom trust roots, disabled certificate verification, and configured proxies. The gateway always uses compiled trust roots; host tooling's `SSL_CERT_FILE` cannot replace them and is ignored. Redirects are disabled. Remote media sources, provider-hosted tools, request credential overrides, and arbitrary pass-through destinations are rejected. Config reloads are validated before swapping the served state, so a rejected reload leaves the previous valid state in place.

| Integration | Status | Marker |
| --- | --- | --- |
| Other model providers, including Gemini | Disabled by provider selection and config validation | `https://disabled.invalid/providers` |
| Python forwarding | Startup refused | `https://disabled.invalid/python-forwarding` |
| Remote model catalog/pricing | Module and startup call disabled | `https://disabled.invalid/model-catalog` |
| External license service | Module disabled, community entitlements retained | `https://disabled.invalid/license` |
| S3 logging | Dependency, module, and registration disabled | `https://disabled.invalid/s3-log` |
| AWS credential discovery and identity federation | Static credentials only; discovery loader disabled | `https://disabled.invalid/aws-auth` |
| Other callbacks, webhooks, MCP, and external integrations | Configuration rejected | `https://disabled.invalid/opencode-policy` |

Markers explain what was disabled. They are never substituted into a request or contacted. The original implementation files are retained for reference, with disabled registrations commented or excluded from compilation. The standalone binary does not serve the upstream browser dashboard.

This change restricts the existing Rust gateway. The pinned gateway serves `/v1/messages`. Its OpenAI `/v1/chat/completions` handler is not implemented and still returns 501. Allowing OpenAI's destination does not add that endpoint. The earlier gateway plan's IAP login, durable accounting, and OpenCode endpoint work remain separate requirements.

Before deployment, enforce default-deny egress outside the process and explicitly permit required private database, DNS, and workload identity connections. Cloud NAT alone does not implement this policy. PostgreSQL and Redis use separate transports, and their destinations require deployment-level restrictions. Process compromise or edits to the binary are outside an application allowlist's protection.

Only exact GET requests to `/health/liveliness` and `/health/readiness` are admitted as unauthenticated health probes. The readiness handler reports the existing database connection state. Inference still requires authentication.

Run the HTTP transport regression suite and gateway checks.

```sh
cargo test --locked -p litellm-http --lib
cargo test --locked -p litellm-auth-aws --lib
cargo test --locked -p litellm-llms --lib bedrock::messages
cargo test --locked -p litellm-gateway --lib -- --test-threads=8
cargo test --locked -p litellm-gateway --bin litellm-gateway process::tests
```

New outbound operations require a reviewed code change to the policy and corresponding positive and negative tests. Do not restore a custom URL, proxy environment setting, generic OpenAI-compatible adapter, or fallback as a shortcut.

See [build and validation results](OPENCODE_VALIDATION.md) for tested behavior and remaining endpoint work.
