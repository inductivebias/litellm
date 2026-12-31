# OpenCode standalone Rust policy

This fork restricts the standalone `litellm-gateway` through gateway configuration and request admission. It does not turn the entire upstream Rust workspace into a network sandbox. Container egress rules must enforce the final network boundary.

## Approved providers

| Provider | Policy | Current native gateway support |
|---|---|---|
| Anthropic | Direct credentials, fixed public API destination | `/v1/messages`, JSON, SSE and tool calls |
| OpenAI | Direct credentials, fixed public API destination | Configurable, but native Chat Completions/Responses routes remain unimplemented in this pinned baseline |
| AWS Bedrock | Claude model IDs, explicit approved region, direct bearer token or access/secret keys with optional session token | Native Messages Invoke and streaming; successful generation still needs authorized AWS credentials for qualification |
| Gemini / Vertex | Disabled | No route |

Required Google infrastructure remains an operator responsibility: for example, retrieve approved Secret Manager values outside this process and inject them as environment variables. The gateway does not run `gcloud`, import Python, or acquire credentials remotely. Adding in-process Google identity, database, or secret-manager access requires a separate explicit endpoint review.

## Code-level restrictions

`crates/gateway/src/restrictions.rs` validates configuration at startup and reload. It rejects other providers, wildcard models, custom base URLs, endpoint/header overrides, alternate credentials, fallback routes, aliases, plugins, MCP, callbacks, remote catalogs, external license verification, remote tools/media, and unknown extension fields. Configurable database/cache and JWT/OAuth integrations are disabled because this standalone deployment has no approved addresses for them.

Model requests must name configured aliases and use the supported Messages fields. Model tool calls are returned to the caller; the gateway does not execute model-generated programs or import code from URLs. This does not validate code an OpenCode client might independently execute.

Remote catalog, license, and S3 callback registrations are commented out. `https://disabled.invalid/...` values are diagnostic markers, never replacement network destinations. Existing upstream source and documentation retain other-provider URLs, but those integrations cannot be enabled through this gateway's supported configuration.

The gateway uses an environment-only secret resolver. `oidc/` references cannot load files, request identity tokens, or use another secret backend, including during initial config resolution. Bedrock without directly supplied credentials fails startup/reload before the normal AWS resolver is invoked. Explicit profiles, roles, metadata endpoints and endpoint override variables are rejected. Shared AWS authentication/signing code is unchanged from the pinned baseline.

Gateway HTTP clients use normal upstream request/error types, with redirects and proxies disabled. Gateway configuration rejects TLS verification and trust overrides. There is no replacement shared HTTP client and no process-wide URL/method/path firewall. The small HTTP pool option and environment-only secret resolver are opt-in; other library consumers retain upstream behavior.

## Credentials and build

Keep credentials in injected environment variables, not checked-in YAML:

```yaml
model_list:
  - model_name: claude
    litellm_params:
      model: anthropic/claude-sonnet-5-6
      api_key: os.environ/ANTHROPIC_API_KEY
  - model_name: bedrock
    litellm_params:
      model: bedrock/us.anthropic.claude-sonnet-4-6
      aws_region_name: us-east-1
      aws_access_key_id: os.environ/AWS_ACCESS_KEY_ID
      aws_secret_access_key: os.environ/AWS_SECRET_ACCESS_KEY
      # For temporary credentials, also set:
      # aws_session_token: os.environ/AWS_SESSION_TOKEN
general_settings:
  master_key: os.environ/LITELLM_MASTER_KEY
```

Bedrock also accepts `api_key: os.environ/AWS_BEARER_TOKEN_BEDROCK`. Remove the Bedrock entry until credentials are supplied. Credential rotation/refresh happens outside the gateway.

From `litellm/rust`:

```sh
cargo build -p litellm-gateway
./target/debug/litellm-gateway --print-egress-policy
LITELLM_CONFIG=/path/to/config.yaml ./target/debug/litellm-gateway
```

The audit flag reports the gateway policy and explicitly states that container egress is separate. See [validation](OPENCODE_VALIDATION.md) and [server qualification](OPENCODE_SERVER_VALIDATION.md) for actual coverage and remaining blockers.
