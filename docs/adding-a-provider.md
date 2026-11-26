# Adding a provider

A provider adapter translates between Awaaz Cursor's validated types and an external API. Adapters must not capture screens, read credentials directly, log content, perform desktop actions, or create their own unrestricted HTTP client.

## 1. Choose the trait

`crates/providers/src/lib.rs` defines three object-safe traits:

```rust
pub trait LlmProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn guide<'a>(
        &'a self,
        context: &'a ScreenContext,
        options: &'a LlmOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<GuideResponse>> + Send + 'a>>;
}
```

`SttProvider` accepts a bounded `WavInput` and returns a `Transcript`. `TtsProvider` accepts bounded text/options and returns `SynthesizedAudio`.

Implement the method by returning `Box::pin(async move { ... })`. Do not add `async_trait` unless the whole trait design is intentionally changed and reviewed.

## 2. Use the hardened transport

Use helpers in `crates/providers/src/http.rs`:

- `endpoint` for fixed or configured URLs;
- `client_for` for DNS validation/pinning and client construction;
- `read_json_limited` or `read_limited` for bounded bodies;
- `map_request_error` for safe network-error mapping.

Never use `reqwest::Client::new()` directly in an adapter. Never enable redirects, environment proxies, native roots outside the configured policy, or unbounded body reads.

For a fixed first-party endpoint, keep the URL as a constant. For a configurable OpenAI-compatible endpoint, validate it through the existing settings rules. Cloud mode must reject loopback, private, link-local, multicast, unspecified, and non-public addresses.

## 3. Protect credentials

Construct adapters with a key supplied by `src-tauri/src/providers.rs`. Store it as `Zeroizing<String>`. Validate length/control characters without echoing the value.

Do not:

- put a key in a URL or query string;
- serialize the adapter or key;
- include headers, request bodies, or response bodies in errors;
- add a key-readback command;
- write a key to settings or diagnostics.

A local-only endpoint may intentionally omit a key; cloud endpoints must require one.

## 4. Validate provider output

### LLM

Parse directly into `GuideResponse`. The type rejects unknown fields. Call `GuideResponse::validate` with the exact sanitized `ScreenContext` used for the request. Do not relax schema rules for a provider that returns Markdown, commentary, action objects, or arbitrary coordinates.

If the API supports a structured schema/tool, pass `guide_response_schema()`. Otherwise instruct it to return JSON only and apply the same local validation. One bounded retry for malformed output is allowed; do not retry indefinitely.

### STT

Bound WAV and response sizes. Validate the returned language against supported languages. Uplift's current adapter is Urdu-only and explicitly rejects a locked English selection.

### TTS

Bound text, audio bytes, sample rate, and channels. Return only supported PCM/WAV formats. Audio buffers are zeroized on drop. Streaming playback is a separate capability; buffering must not be described as streaming.

## 5. Register the provider

1. Add an enum variant and validation rules in `crates/core-types/src/settings.rs`.
2. Add construction/key handling in `src-tauri/src/providers.rs`.
3. Add the TypeScript provider type and localized labels in `src/types.ts` and `src/i18n.ts`.
4. Add Settings controls and test actions in `src/App.tsx`.
5. Ensure local-only settings reject cloud-only LLM/STT/TTS selections.
6. Export any new public types from `crates/providers/src/lib.rs`.

The provider's `id()` must be a short lowercase token suitable for diagnostics.

## 6. Test without live keys

Add unit tests for:

- request bounds and option mapping;
- malformed, oversized, or unsafe responses;
- credential and endpoint validation;
- language support;
- safe error mapping.

Add recorded or synthetic HTTP fixture coverage where the transport allows a local test endpoint. Tests must not contain real keys or personal screen data.

Run:

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm run lint
npm test
npm run build
```

## 7. Evaluate quality and privacy

A provider is not release-ready merely because its adapter compiles. Evaluate:

- Urdu, English, and Roman Urdu instruction quality;
- refusals on sensitive screens;
- target selection against recorded fixtures;
- latency and timeout behavior;
- data retention and training terms of the external service;
- behavior when the network, credential, quota, or response format fails.

Document the provider's endpoint, data handling, model defaults, language limits, and costs in the README or provider documentation. Prompt/provider changes require benchmark evidence before acceptance metrics are claimed.
