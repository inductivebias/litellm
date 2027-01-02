# rules

- Gemini uses Google's OpenAI-compatible Chat Completions endpoint and the shared chat types and stream transformer.
- Authentication uses only the host's cached metadata credentials. Project and location are deployment configuration, never discovered from caller credentials.
- Preserve opaque thought signatures on tool calls and messages. Normalize total output usage to include reasoning while keeping its detail count.

# references

- https://docs.cloud.google.com/gemini/platform/models/migrate/openai/auth-and-credentials
- https://docs.cloud.google.com/gemini/platform/models/migrate/openai/examples
- https://docs.cloud.google.com/gemini/platform/models/start/get-started-with-gemini-3
