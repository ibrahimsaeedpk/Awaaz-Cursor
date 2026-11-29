# Architecture

## Overview

Awaaz Cursor is a local-first Tauri 2 application. Rust owns all privileged operations; React renders the main window and transparent overlays. There is no project-operated server.

```text
main React UI --explicit IPC--> SessionController --> SessionWorker
                                                   |-- Microphone
                                                   |-- Screen capture + UIA
                                                   |-- ProviderSet
                                                   |-- AudioPlayer / Windows SAPI
                                                   +-- OverlayManager

read-only keyboard/mouse hooks --> SessionController commands
overlay window <---- receive-only overlay display events
```

## Workspace

| Crate | Responsibility |
| --- | --- |
| `crates/core-types` | Settings, languages, redaction, screen context, prompts, guide schema, coordinate/target validation |
| `crates/providers` | Object-safe LLM/STT/TTS adapters and hardened HTTP transport |
| `src-tauri` | Windows integration, Tauri IPC, sessions, capture, audio, input hooks, persistence, diagnostics |

Provider traits return boxed futures so a session can hold `Box<dyn LlmProvider>`, `Box<dyn SttProvider>`, and a TTS backend without async-trait coupling.

## Trust boundaries

### Frontend ↔ Rust

Tauri capabilities enumerate individual commands; the frontend has no generic shell, filesystem, or credential interface. The overlay capability can receive events but cannot invoke commands. The main window does not expose a global Tauri object.

The CSP allows only bundled assets, local fonts/data images, and the Tauri IPC channel. The asset protocol and prototype freezing prevent an injected script from turning local file access into a generic capability.

### Screen and model

Everything originating on screen or from a model is untrusted:

1. Capture verifies foreground identity, monitor identity, blocked processes, and secure input.
2. UIA content is length-bounded, private/password values are blanked, and elements are pruned to safe visible controls.
3. `ScreenContext::sanitize_for_provider` redacts numeric secrets and removes images when secure input is present.
4. Prompt construction JSON-encapsulates all observations and explicitly labels strings as untrusted.
5. Model JSON rejects unknown/action fields, wrong languages, unsafe instructions, excessive content, and unavailable targets.
6. Target resolution rechecks the foreground window and uses fresh UIA runtime IDs or point hit-testing.
7. Overlay geometry is clamped to physical monitor coordinates.

A model cannot cause an action. It can only select a safe explanation and a target already present in the captured context.

### Rust ↔ provider

`crates/providers/src/http.rs` is the only network transport. It:

- accepts only approved HTTP(S) endpoints without userinfo, query, or fragment;
- resolves and pins public DNS addresses in cloud mode;
- permits loopback only for configured local-only OpenAI-compatible endpoints;
- disables redirects and environment proxies;
- enforces connect/request timeouts and bounded streamed/declared response sizes;
- maps failures to fixed `ProviderError` variants without response-body leakage.

API keys are read from Windows Credential Manager into zeroizing strings only when a provider is constructed. They are not returned to the frontend or included in diagnostics.

## Session state machine

A bounded Tokio MPSC queue serializes session commands. One worker owns the active session, microphone task, capture task, provider calls, playback, and history publication. This prevents duplicate target clicks and competing recordings.

Phases:

```text
Idle -> Listening -> Transcribing -> Thinking -> Waiting -> Thinking -> ...
  |          |            |           |          |          |
  +----------+------------+-----------+----------+----------+-> Done / Cancelled / Error
```

- `Waiting` enables Next, Back, Repeat, Retry, and Cancel together.
- An `Arc<AtomicBool>` cancellation token interrupts provider waits, capture, and speech.
- Repeat is emitted once after 20 seconds while waiting.
- A terminal generation check prevents an old overlay auto-hide from hiding a newer session.
- History is a 20-entry in-memory deque; closing the process discards it.

## Capture and coordinates

The process becomes per-monitor-v2 DPI aware before windows are created. Capture uses Windows Graphics Capture for one frame with cursor and border excluded. The application draws its own crosshair in physical desktop coordinates.

Images are validated as RGBA, downscaled with bilinear filtering, converted to RGB, and JPEG-encoded at quality 80. `scale_back` maps model image points back to physical coordinates. Mixed-DPI and negative-origin monitors are covered by unit tests.

Overlay and main windows use `WDA_EXCLUDEFROMCAPTURE` so Awaaz Cursor does not capture itself.

## Audio

- Microphone: `cpal`, dedicated worker, 16 kHz mono PCM, linear resampling, silence trimming, WAV encoding.
- Samples and synthesized audio/WAV buffers are zeroized on drop where ownership is unique.
- Cloud TTS is currently buffered before playback; it is not WebSocket streaming.
- Fixed UI/error phrases use a bounded provider/voice-specific memory cache.
- Connectivity failures use cached cloud audio when available, otherwise local Windows SAPI.
- Windows SAPI is the offline TTS option and the required local-only backend.

## Storage

| Data | Location | Lifetime |
| --- | --- | --- |
| API keys | Windows Credential Manager | Until user removes them |
| Settings | App-data JSON, atomic replace | Persistent |
| Diagnostic events | App-data `logs/awaaz.log` + one backup | Rotates at 5 MB |
| Screenshot/UI tree/audio/transcript | Memory | Current session |
| Last 20 session transcripts/answers/steps | Memory | Until process exit or clear |

No screenshot, audio file, transcript file, or session-history database is written.

## Input hooks

`WH_KEYBOARD_LL` and `WH_MOUSE_LL` hooks are read-only and always call `CallNextHookEx`. Injected and auto-repeat keyboard events are ignored. The hook retains only hotkey/session state, not a set of arbitrary pressed key codes. The module imports no `SendInput`, `keybd_event`, or `mouse_event` API.

Hooks translate configured hotkeys, Right Ctrl, arrows, R, Escape, pause, typed fallback, and clicks on the active target into internal session commands. They never synthesize input.

## Verification strategy

- **Unit:** redaction, settings, target math, prompt containment, guide validation, audio resampling, session controls, diagnostics, and hook key matching.
- **Frontend model:** overlay geometry, RTL language tags, caption/target avoidance, and pointer/listening-bubble clamping.
- **Integration:** synthetic provider and HTTP behavior; live keys are never required in CI.
- **Interactive Windows:** capture/password tests are opt-in because they open temporary test windows.
- **Acceptance:** live tutorial, 60 recorded pointing cases, audio quality, hotkey conflicts, performance, and first-time-user studies remain release gates, not unit-test claims.
