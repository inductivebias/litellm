# Rust gateway server qualification

The narrowed standalone gateway was tested on an existing GKE services node on 2026-12-31, using a temporary pod in an existing smoke-test namespace. All **38 checks passed** and the pod was deleted. The test used authenticated Kubernetes port forwarding and actual provider APIs.

| Artifact | Identity |
| --- | --- |
| Product commit | `89383c1064054f488c694b1b617b0cdd887c1ab4` |
| Image digest | `sha256:87e3608c515fb8307e37ead61bcf1486ef0b0a498bff30b62f45d5ddfe8f2e24` |
| Executable SHA-256 | `a9765d134f8efcba3626916b6de5d1ab10f01d19eebb6605a0ce1e71c2043699` |
| Gateway policy | `opencode-gateway-v3` |
| Build | Debug binary with debug symbols removed; pinned Debian Bookworm slim |

The image contained no Python, pip or uv executable. The process check found the Rust gateway, the test sleeper and the inspection shell. No Python application code, proxy, SDK or application test harness was used.

Approved credentials were read from existing Secret Manager versions into client memory and passed through standard input to the Rust process environment. They were absent from the image, pod manifest, command arguments, Git and receipts. The gateway master key was generated for this test.

## Results

| Check | Observed result |
| --- | --- |
| Executable hash and policy | Matched the tested artifact |
| Liveliness and readiness | 200 |
| Claude Messages JSON, SSE, tools and streamed tools | 200, with usage, tool use and terminal stream events |
| Missing authentication | Refused with 501 credential |
| Unknown, Gemini and unapproved Bedrock models | Refused with 501 model |
| URL, fallback, metadata, AWS-region/endpoint, remote-media and hosted-tool overrides | Refused with 501 body |
| Bedrock bearer and explicit signed-key requests, JSON and streaming | AWS 403 for deliberate dummy credentials |
| Missing Bedrock credentials and unset environment references | Startup refused before credential discovery |
| Plugins, MCP, external database/cache configuration | Startup refused |
| OIDC credential references | Refused before remote resolution |
| Custom URL, fallback, Gemini, Bedrock endpoint and AWS profile configuration | Startup refused |
| Fully configured Python forwarding | Startup refused |
| Final health and pod cleanup | 200; pod deletion verified |

The live Claude model was `anthropic/claude-sonnet-5-6`. Bedrock probes used `bedrock/us.anthropic.claude-sonnet-4-6` in `us-east-1`. Clients used Node and shell.

## Scope and remaining blockers

No authorized AWS credential was available, so this does not prove successful Bedrock generation. Native OpenAI gateway routing remains unimplemented: the Chat Completions probe returned 501. The public IAP edge, interactive OpenCode client, durable accounting, permanent deployment, release performance and production network restrictions are not qualified by this test.

Each temporary pod had a 30-minute deadline, requested 250m CPU and 512 MiB, and was limited to one CPU and 1 GiB. It ran as a non-root user with a read-only root filesystem, dropped capabilities and no service-account token mount. Existing workloads, node-pool scaling, IAM and network policies were unchanged.

This report supersedes the earlier shared-HTTP-firewall qualification. The gateway now has configuration/request restrictions, redirect prevention and direct credential checks; it is not a process-wide network sandbox. Container egress is a separate requirement.

The [PR](https://github.com/inductivebias/litellm/pull/1) contains the reproduction client, image configuration, commands and blockers. See [Rust validation](OPENCODE_VALIDATION.md) for the 1,672 passing tests and workspace lint results.
