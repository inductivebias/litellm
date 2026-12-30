# Rust gateway server qualification

The standalone Rust gateway was tested on an existing GKE services node on 2026-12-30. The qualification used temporary pods in an existing smoke-test namespace and authenticated Kubernetes port forwarding. It did not use the older Python pilot or a local substitute for the provider APIs.

The tested product commit is `83a00501e8ccd7bc459fa9ae657db03d30cc541e`. The subsequent source change strengthens an inline Rust test for fully configured forwarding. A rebuild after that change produced a byte-identical runtime executable.

| Artifact | Identity |
| --- | --- |
| Container image | `sha256:7adda6db0c75e297759691287698a30a9cae082096490c1709df882698491fbc` |
| Runtime executable | `e6d5a1676ca48915b101e556b980e17c4082c5d4502ff8c04987714d7b78edd6` |
| Enforced policy | `opencode-restricted-v2` |
| Runtime base | Pinned Debian Bookworm slim |
| Build profile | Debug build with debug symbols removed |

The image contained no Python, pip, or uv executable. The server process check found the Rust gateway, the bounded test sleeper, and the shell used to inspect them. No Python proxy, Python SDK, or Python test harness was started. The PR changes no Python source files.

Provider credentials were read from existing Secret Manager versions into the test client's memory and passed through standard input to the Rust process environment. They were not put in the image, pod manifest, command arguments, Git, or test receipts. The gateway key was generated for the test and discarded with the pod.

## Results

There were 32 distinct passing checks across the runtime run and a targeted startup-rejection rerun. The rerun checked the CLI's actual error representation and supplied all required forwarding settings. No runtime implementation change was needed.

| Check | Observed result |
| --- | --- |
| Image executable and policy | Expected SHA-256 and policy matched on the node |
| Python runtime and process checks | Absent |
| Unauthenticated liveliness and readiness probes | 200 |
| Claude Messages, JSON | 200 with text and usage |
| Claude Messages, SSE | 200 with content and terminal `message_stop` |
| Claude custom tool | 200 with `echo` tool use |
| Claude streamed custom tool | 200 with tool use, JSON deltas, and `message_stop` |
| Missing caller authentication | Refused with 501 `credential` |
| Unknown, Gemini, or other Bedrock models | Refused with 501 `model` |
| Request URL, fallback, metadata, AWS-region, AWS-endpoint, and hosted-tool overrides | Refused with 501 `body` |
| Bedrock bearer and signed-key requests, JSON and streaming | Reached AWS and received 403 for dummy credentials |
| Bedrock without credentials, JSON and streaming | Failed locally with credential discovery disabled |
| Custom URL, fallback, Gemini, Bedrock endpoint, and AWS profile configuration | Startup refused with `Restricted` |
| Fully configured Python-forwarding mode | Startup refused with `Restricted("Python forwarding mode")` |
| Health after the rejected requests | 200 |

The configured live Claude model was `anthropic/claude-sonnet-5-6`. The Bedrock authentication probes used `bedrock/us.anthropic.claude-sonnet-4-6` in `us-east-1`. Tests used shell and Node HTTP clients against the Rust process. They did not invoke Python application code.

## Cleanup and scope

All qualification pods were deleted, and a final label-based query confirmed none remained. Each pod had a 30-minute deadline, requested 250 millicores and 512 MiB, and was limited to one CPU and 1 GiB. The container ran as a non-root user with a read-only root filesystem, dropped capabilities, and no mounted service-account token. Existing services, node-pool scaling, IAM, and network policies were not changed.

This qualifies the Rust gateway's functional behavior on a real cluster node. It does not qualify the planned public IAP edge, OpenCode interactive client, durable accounting, production network allowlist, release-build performance, or a permanent deployment.

Successful Bedrock generation remains untested because no authorized AWS credential was available. Dummy-token rejection proves transport and authentication routing, not generation. Native OpenAI gateway routes remain unimplemented, with `/v1/chat/completions` returning 501. Neither limitation is bypassed through Python.

The [PR](https://github.com/inductivebias/litellm/pull/1) contains the reproduction client, runtime configuration, commands, and remaining live-test blockers. See [the full validation record](OPENCODE_VALIDATION.md) for the 1,963 Rust tests and workspace lint results.
