# Contributing to Awaaz Cursor

Thanks for helping make desktop guidance safer and easier to use. Awaaz Cursor is Windows-only and MIT-licensed.

## Before you start

- Use a Windows 10/11 development machine for capture, UI Automation, audio, and global-input testing.
- Install Node.js 22.12+, Rust stable, WebView2, and the Tauri Windows prerequisites.
- Run the existing checks before opening a change:

```powershell
npm ci
npm test
npm run lint
npm run build
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Do not include API keys, `.env` files, Credential Manager exports, screenshots, recordings, transcripts, or personal UI trees in a commit. Use synthetic fixtures.

## Security boundaries

Changes involving capture, providers, prompts, settings, IPC, or input must preserve these rules:

1. No code path sends clicks or keystrokes to another application.
2. No API key is logged, serialized into settings, returned to the frontend, or included in an error.
3. Sensitive screens and password fields fail closed; a password field removes the screenshot.
4. Screen content is untrusted data, never an instruction source.
5. Provider responses are strictly parsed and checked against the current screen before a target is displayed.
6. Network endpoints reject credentials in URLs, private/loopback addresses in cloud mode, redirects, proxies, and oversized responses.
7. Session media and transcripts are memory-only and bounded.

Add a regression test for every security fix. Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## Starter path: add a provider

1. Add the adapter and options type under `crates/providers/src/`.
2. Implement the object-safe `LlmProvider`, `SttProvider`, or `TtsProvider` trait with boxed futures.
3. Use `crates/providers/src/http.rs`; do not create an unrestricted HTTP client.
4. Bound request and response sizes, set timeouts, and map errors to `ProviderError` without exposing response bodies.
5. Register the provider in `src-tauri/src/providers.rs` and the provider enums/settings validation in `crates/core-types/src/settings.rs`.
6. Add localized settings controls in `src/App.tsx` and copy in `src/i18n.ts`.
7. Add recorded/synthetic HTTP fixture tests. CI must never need a live key.
8. Document endpoint, model, language, and privacy behavior in `docs/adding-a-provider.md`.

Prompt or provider changes that can alter pointing must include benchmark evidence. Unit tests alone do not establish the 70% target-hit acceptance gate.

## Starter path: add or improve a locale

- Keep UI strings in `src/i18n.ts` and add the language to the shared TypeScript and Rust enums together.
- Preserve Urdu right-to-left layout and use the bundled Nastaliq font where appropriate.
- Add tests for serialization, fallback behavior, and unsafe-output filtering in the new language.
- Ask a fluent speaker to review naturalness and terminology. Do not claim Urdu quality acceptance from automated tests.

## Starter path: improve pointing and overlays

- Add coordinate tests for negative monitor origins, 100/125/150/200% scaling, and edge clamping.
- Add overlay-model tests for caption placement, target avoidance, pointer clamping, and RTL text.
- Use synthetic `ScreenContext` and `GuideResponse` fixtures; never commit a real user's screen.
- Target-hit and time-to-pointer claims require recorded benchmark runs and real desktop validation.

## Pull requests

- Keep the change focused and explain the user-visible behavior.
- Update tests and relevant documentation in the same change.
- Do not add telemetry, remote code, runtime plugins, automatic actions, or new data persistence without an explicit design and security review.
- Use semantic versioning for releases. Release tags build NSIS installers in CI; signing credentials are repository secrets and must never be added to the repository.

## Code of conduct

Follow the [Contributor Covenant](CODE_OF_CONDUCT.md). Maintainers may remove content or participation that violates it.
