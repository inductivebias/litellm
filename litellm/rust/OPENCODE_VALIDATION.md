# OpenCode standalone gateway validation

The narrowed implementation is product commit `89383c1064054f488c694b1b617b0cdd887c1ab4`, based on pinned upstream `9f6ea12a6a10792381a438e891a20801d9e79203`. Shared AWS authentication, provider adapters and dependency manifests match that baseline. The gateway enforces direct credentials and disables unapproved integrations; container egress enforcement is separate.

## Build and regression checks

| Check | Result |
| --- | --- |
| Rust gateway build | Passed, debug profile |
| Complete gateway library suite | 1,365 passed |
| Standalone binary suite | 48 passed |
| HTTP library suite | 193 passed |
| Secret resolver integration suites, default features | 66 passed |
| Workspace Clippy, production and test/bench passes | Passed |

The runtime test suites listed above total **1,672 passing tests**, with no ignored tests in those runs. This is not a claim that the entire upstream workspace's runtime suites or CI ran.

Commands from `litellm/rust`:

```sh
cargo build --locked -p litellm-gateway
cargo test --locked -p litellm-gateway --lib -- --test-threads=8
cargo test --locked -p litellm-gateway --bin litellm-gateway
cargo test --locked -p litellm-http --lib
cargo test --locked -p litellm-secrets
./target/debug/litellm-gateway --print-egress-policy
```

From the repository root, `make lint-rust-clippy` runs both required workspace passes. Formatting and `git diff --check` also passed.

The regression checks cover provider/model/region restrictions, configuration and request overrides, reload refusal, credential lookup suppression, remote source rejection, HTTP redirects/proxies, TLS overrides, health probes, and standalone forwarding rejection. Retained database/cache adapters are tested independently of standalone configuration, which cannot enable them. The upstream remote-catalog suite remains excluded because that registration is disabled.

## Live qualification and limits

See [the real-server report](OPENCODE_SERVER_VALIDATION.md) for the executable hash, image digest, actual provider requests, startup rejection checks and cleanup. The test image and clients use Rust, shell and Node; no Python application source, proxy, SDK or application test harness is involved.

The original comparison at the pinned upstream baseline observed one request at a custom-URL receiver and a 200 response. The restricted gateway refused the same configuration before serving, and the receiver observed zero requests. That historical before/after check established the original configuration restriction. Current build and live results supersede the earlier broad shared-HTTP-policy qualification.

Known limits remain:

- Native OpenAI Chat Completions/Responses gateway routes are unimplemented in the pinned baseline; the Chat Completions probe returns 501.
- Bedrock generation requires authorized AWS credentials. Dummy-token/key 403 responses prove transport and authentication routing, not successful generation.
- The public IAP edge, OpenCode interactive client flow, durable accounting, production egress rules, release performance and permanent deployment are separate work.
- The gateway's existing refusal status is generally 501; these checks do not claim standard 400/401 mapping.

The [PR](https://github.com/inductivebias/litellm/pull/1) remains a draft while required live cases are blocked. See [the policy](OPENCODE_SECURITY.md) for the supported credential configuration and scope.
