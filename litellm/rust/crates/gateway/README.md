# Rust gateway

## Fork provider policy

Gateway configurations may select OpenAI, Anthropic, or Bedrock. The provider must be explicit, either in the model prefix or `custom_llm_provider`. These checks run at boot and reload. Gemini support is separate work and remains unavailable in this PR.

The `PROVIDERS` map in `src/resources.rs` is built once and passed into validation. Set a provider's entry to `true` to allow it. Missing or `false` entries are rejected. Changing this map does not add an inference adapter or route.

Supply provider keys directly, including through `os.environ/NAME` references. Named credential indirection and provider `oidc/` keys are rejected. OpenAI requires an API key. Anthropic accepts a direct key or the explicitly configured Google workload identity below. Bedrock requires a bearer token (`api_key` or `AWS_BEARER_TOKEN_BEDROCK`) or explicit `aws_access_key_id` and `aws_secret_access_key`, optionally with `aws_session_token`. Profiles, role assumption, and automatic credential discovery cannot substitute for those Bedrock credentials. Set AWS keys through model parameters or their environment references, rather than relying on ambient AWS discovery.

This is a configuration check, not an outbound firewall. HTTP clients, redirects, custom endpoints, fallback routing, and integrations retain upstream behavior. Restrict destinations at the container/network boundary and configure only the integrations you intend to use. `LITELLM_LOCAL_MODEL_COST_MAP=true` uses bundled pricing without a remote refresh.

Run the Rust binary directly with `LITELLM_CONFIG`, `HOST`, and `PORT` set. Leave `LITELLM_FORWARD_*` unset to use standalone mode. This branch serves Messages and OpenAI Responses. OpenAI Chat Completions and Gemini still need separate implementation.

## Anthropic Google workload identity

Set all four operator-owned environment values, `ANTHROPIC_FEDERATION_RULE_ID`, `ANTHROPIC_ORGANIZATION_ID`, `ANTHROPIC_SERVICE_ACCOUNT_ID`, and `ANTHROPIC_WORKSPACE_ID`. Omit `api_key` from Anthropic model deployments and remove `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`. Partial WIF configuration, mixed WIF/static credentials, and custom Anthropic destinations fail startup. With all four variables absent, static-key behavior is unchanged.

Bind the GKE Kubernetes service account to the Google service account admitted by the Anthropic federation rule. Permit the pod to access the GKE metadata server at `169.254.169.254:80` and Anthropic at `api.anthropic.com:443`. The credential source requests a Google identity for audience `https://api.anthropic.com`, then exchanges it at `/v1/oauth/token`. Credential requests have fixed destinations, no redirects or proxies, 15-second timeouts, and bounded response bodies.

The existing Messages `WorkloadIdentity` hook and bearer-header handling receive the resulting credential. Each configured source shares one in-memory cache and one exchange among concurrent requests. The next request renews after 90% of the advertised lifetime or five minutes, whichever is earlier. Failed exchanges are coalesced for one second and fail the request without using an old credential or an API key. An in-flight stream keeps its established connection. Logs record successful renewal and lifetime values, never tokens.

See the [Google WIF setup](https://platform.claude.com/docs/en/manage-claude/wif-providers/gcp) and [exchange contract](https://platform.claude.com/docs/en/manage-claude/wif-reference). Application admission, provider credential acquisition, usage attribution, and billing remain separate concerns.

## Upstream usage

The binary reads YAML from `LITELLM_CONFIG` and mounts configured MCP servers alongside inference routes. MCP startup requires a resolvable `general_settings.master_key`. Every MCP and REST request uses the gateway's shared authentication middleware

## Run MCP locally

From the repository root, start the Python fixture in one terminal:

```sh
MCP_HOST=127.0.0.1 MCP_PORT=8090 .venv/bin/python tests/integration/_support/mcp_e2e_upstream_server.py
```

Start the gateway in another terminal with the example configuration:

```sh
LITELLM_MASTER_KEY=local-mcp-key \
LITELLM_CONFIG=litellm/rust/crates/gateway/mcp_config.yaml \
HOST=127.0.0.1 PORT=4000 \
cargo run --manifest-path litellm/rust/Cargo.toml -p litellm-gateway
```

Call a tool through REST:

```sh
curl -sS http://127.0.0.1:4000/mcp-rest/tools/call \
  -H 'Authorization: Bearer local-mcp-key' \
  -H 'Content-Type: application/json' \
  -d '{"server_id":"math","name":"add","arguments":{"a":2,"b":3}}'
```

MCP clients can connect to `/mcp` or the scoped `/math/mcp` endpoint with the same admission credential. Tool names on the MCP endpoint carry the configured alias or server-name prefix

## Configuration behavior

`Config::load` resolves nested `include` files once in breadth-first order. Included lists append and other top-level values replace earlier values. Paths resolve relative to the declaring file, with the root config directory as a fallback

`environment_variables` provides scalar overrides to the injected secret source and HTTP settings without changing process globals. Credentials, static headers, URLs, and stdio environment values can reference `os.environ/NAME`. Model providers and MCP share the host's HTTP settings, including TLS certificates and environment proxies. Explicit environment HTTP settings take precedence over `litellm_settings`

Each MCP entry supports HTTP or stdio transport, an optional pinned `server_id`, alias, tool allowlist, timeout in seconds, and positive `max_concurrent_requests`. Omitted or empty tool allowlists allow all upstream tools. HTTP entries accept `static_headers` and static API-key, bearer, basic, authorization, or token credentials. Stdio entries accept `command`, `args`, and `env`. Use explicit secret references in `env` to pass configured credentials to a child process

The gateway initializes upstreams before opening its listener. Startup fails when credentials cannot be resolved or an upstream cannot initialize. Shutdown cancels upstream connections and terminates owned stdio children

The config schema preserves Python sections, but parsing a section does not implement its service. MCP OAuth, database-backed server management, guardrails, spend accounting, local Python tools, and legacy SSE upstream connections remain unimplemented. Unsupported MCP settings and configured guardrail policies fail at startup. Incoming legacy SSE clients remain supported
