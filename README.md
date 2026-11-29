# Awaaz Cursor

Awaaz Cursor is an open-source, Windows-only desktop assistant that explains what is on your screen in Urdu, English, or Roman Urdu. Hold a hotkey, ask a question, and receive a spoken step with a pointer or highlight.

**It never clicks, types, or performs actions for you.** The only click it observes is your own click on a highlighted target to advance the guide.

## Privacy and security

- API keys are stored in Windows Credential Manager, never in settings files or logs.
- Screenshots, UI trees, microphone audio, and transcripts stay in memory and are discarded after the session.
- Password fields suppress screenshots. Password managers and Windows Security are blocked by default.
- Screen text is treated as untrusted data. The app rejects unsafe model instructions, URLs, phone numbers, and requests for secrets.
- There is no hosted backend, runtime plugin system, remote code loading, auto-updater, or telemetry.
- Diagnostic logs contain only bounded timing and status fields, rotate at 5 MB, and never contain screen content.

Read the [privacy design](docs/privacy.md) and [security policy](SECURITY.md) for details.

## Requirements

- Windows 10 22H2 or Windows 11, x64
- WebView2 Runtime
- A microphone for voice questions
- Provider API keys, or a local OpenAI-compatible LLM/STT endpoint

## Install and run from source

1. Install Node.js 22.12 or newer, Rust stable, and the WebView2 Runtime.
2. Install the Tauri Windows prerequisites from the official Tauri documentation.
3. From this directory, run:

```powershell
npm ci
npm run tauri dev
```

For a production desktop build:

```powershell
npm run build
npm run tauri build
```

The configured bundle target is an NSIS installer. Code signing must be configured by the publisher before distributing an installer.

## Hosted website

The Vercel site is a separate static landing page. It does not load the desktop React app because screen capture, audio, credentials, global hotkeys, and provider calls require the Windows Tauri backend.

```powershell
npm ci
npm run build:web
```

Vercel uses `vercel.json` to run `build:web` and publish `dist-web`. Preview the site locally with `npm run dev:web`.

## Bring your own key

Open **Settings → Providers** after completing setup. Awaaz Cursor supports:

- LLM: Anthropic, Gemini, or an OpenAI-compatible endpoint
- STT: Uplift or an OpenAI-compatible endpoint
- TTS: Uplift or offline Windows SAPI

Keys are write-only in the UI: they can be saved or removed, but cannot be read back. Local-only mode requires an OpenAI-compatible local LLM and STT endpoint plus Windows SAPI.

## Controls

| Control | Action |
| --- | --- |
| Hold `Ctrl+Alt+Space` | Ask a voice question; release to submit |
| Double-tap the voice hotkey | Explain what you are pointing at |
| Hold Right `Ctrl` | Alternative voice control when the default hotkey is selected |
| `Esc` | Cancel the current session |
| Click the highlighted target | Advance one step |
| `Right Arrow` / `Left Arrow` | Next / previous step |
| `R` | Repeat the current spoken step |
| `Ctrl+Alt+P` | Pause / resume |
| `Ctrl+Alt+T` | Open typed-question fallback |

Global hooks only observe input and always pass it to the active application. The codebase contains no input-injection API.

## Verification

```powershell
npm test
npm run lint
npm run build
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Tests use recorded or synthetic fixtures and do not require live provider keys. Two Windows capture tests are ignored by default because they require an interactive desktop and briefly open test windows.

## Project layout

- `src-tauri/` — Windows shell, capture, UI Automation, input hooks, audio, sessions, and IPC
- `crates/core-types/` — validated settings, privacy filtering, prompts, targets, and guide schema
- `crates/providers/` — LLM, STT, TTS, and hardened HTTP adapters
- `src/` — React main window and transparent overlay
- `web/` — static landing page hosted on Vercel
- `docs/` — architecture, provider integration, and privacy documentation

## Contributing and roadmap

Start with [CONTRIBUTING.md](CONTRIBUTING.md). Provider, locale, and benchmark contributions are especially welcome. Prompt changes must include regression tests and a benchmark run.

The current source is an MVP implementation. The 60-case pointing benchmark, live-provider acceptance runs, first-time user study, recorded demo, and signed release installer still require release-time validation; no acceptance metric is claimed from unit tests alone.

Urdu readers can start with [README اردو](README.ur.md). See [CHANGELOG.md](CHANGELOG.md) for bilingual release notes.

## License

MIT. See [LICENSE](LICENSE). The bundled Noto Nastaliq Urdu font is licensed under the SIL Open Font License; its license is included at `public/fonts/OFL.txt`.
