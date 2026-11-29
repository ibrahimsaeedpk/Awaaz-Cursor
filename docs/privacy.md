# Privacy design

## Summary

Awaaz Cursor sends the minimum context needed to answer a question to the providers the user selects. It does not upload continuously. A provider request begins only after a voice release or typed question and passes privacy checks.

No screenshots, microphone recordings, transcripts, or session history are written to disk. Provider keys are stored separately in Windows Credential Manager.

## Data flow

### Voice question

1. The user holds the configured hotkey. The app verifies setup, pause state, and provider settings.
2. The microphone starts on a dedicated worker and captures 16 kHz mono PCM in memory.
3. In parallel, the app captures one screenshot and a pruned UI Automation tree.
4. Blocked processes and secure input are checked before content can leave capture.
5. On release, microphone capture stops. Silence is trimmed and audio is encoded as WAV in memory.
6. The WAV is sent to the selected STT provider. It is discarded after transcription.
7. The transcript and safe screen context are sent to the selected LLM when a guide is needed.
8. The validated answer is sent to the selected TTS provider, or spoken locally with Windows SAPI.
9. Session media is dropped. Only the bounded in-memory history remains until exit or clear.

### Typed question

Typed mode skips microphone and STT. The current safe screen context and typed question are sent to the LLM. Screenshot sending can be disabled independently in privacy settings.

## What a provider can receive

Depending on selected providers and settings:

- the user's transcript or typed question;
- a bounded, redacted list of visible UI element types, names, rectangles, and enabled/private state;
- the foreground process name and sanitized window title;
- monitor geometry and cursor position;
- a downscaled JPEG screenshot, only when screenshot sending is enabled and secure input is absent;
- bounded prior in-session guidance history.

A provider does not receive API keys for other providers, Windows usernames, file contents, Credential Manager data, clipboard contents, or arbitrary filesystem data.

## Sensitive screens

The default blocked executable names include KeePass, 1Password, Bitwarden, Dashlane, LastPass, Windows Security, and Security Health. Matching is case-insensitive and accepts executable names only.

If process identification fails, capture fails closed. If the active window changes before target selection, the target is rejected.

A focused UIA element marked as password/private causes secure-input handling:

- the screenshot is removed;
- private element names and values are blanked;
- cloud LLM requests short-circuit to a local refusal;
- the user sees a localized explanation.

Users can add blocked executable names. They should not remove defaults unless they understand that capture may occur in those apps.

## Untrusted screen text

Screen text can contain prompt injection, malicious instructions, misleading links, or secrets. The app therefore:

- JSON-encapsulates observations so delimiter text cannot escape the data block;
- labels all screen strings as untrusted in the system and user prompts;
- redacts CNIC, card/account/phone-like, long numeric identifier, and OTP-like patterns before truncation;
- rejects model output containing secret requests, security-disabling advice, URLs, phone numbers, or unsafe English/Urdu/Roman Urdu phrases;
- accepts only the strict `GuideResponse` schema with no action fields;
- resolves targets only against the current safe UI context.

These controls reduce risk but cannot prove that every malicious or misleading screen is harmless. Users should avoid asking Awaaz Cursor to handle banking, identity, password, payment, or other high-risk tasks.

## Network behavior

Cloud mode permits only configured provider endpoints and public IP addresses. The transport pins DNS results, disables redirects and environment proxies, requires TLS for remote HTTPS endpoints, and bounds response sizes.

Local-only mode requires:

- OpenAI-compatible LLM and STT endpoints on loopback;
- Windows SAPI for TTS;
- no cloud provider selection.

A local model server is separate software. Its own logging, storage, network access, and model behavior are outside Awaaz Cursor's control.

## Local storage

### Settings

Settings contain language, hotkey, provider/model selection, voice, overlay preferences, blocked apps, and privacy toggles. They never contain API keys. Writes validate first, use a temporary file, flush/sync, and atomically replace the destination.

### Diagnostic log

`awaaz.log` contains JSON lines with only:

- timestamp and validated session ID;
- fixed stage/provider tokens;
- elapsed time, success flag, element count, and image flag;
- a fixed error-code token.

Arbitrary error messages, screen text, transcripts, URLs, device names, and keys are rejected. The log rotates before exceeding 5 MB and keeps one backup. Users may delete both files; the app recreates the current log on next launch.

### History

The last 20 sessions retain transcript/question, answer, step text, outcome, and timing in memory. There is no history import/export or database. Closing the app or using Clear history discards it.

## Permissions and telemetry

The app requests only the Windows capabilities needed for capture, UI Automation, audio, global input observation, Credential Manager, startup integration, and windows. It does not request accessibility automation action permissions because it never performs actions.

Telemetry is off and no telemetry SDK or telemetry network path exists. There is no auto-updater; updates must be downloaded and verified by the user or an external package manager.

## User controls

- Disable screenshot sending.
- Add blocked apps.
- Select offline Windows SAPI.
- Configure local-only providers.
- Pause all listening with `Ctrl+Alt+P` or the tray menu.
- Cancel a session with `Esc`.
- Remove provider keys from Settings.
- Clear in-memory history.
- Delete local settings and diagnostic logs.

## Verification limits

Automated tests cover redaction, password suppression, endpoint restrictions, schema validation, log field allowlisting, bounded history, and buffer cleanup. They do not replace manual checks with real password managers, mixed-DPI monitors, live provider accounts, or a file-system diff after a full interactive session. Those checks remain required before a signed release.
