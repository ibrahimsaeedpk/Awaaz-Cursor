# Security Policy

## Supported versions

Security fixes apply to the latest `0.1.x` beta source and the most recent signed release, when one is published. Older builds should be upgraded after validating the release signature.

## Private disclosure

Do not open a public issue for a vulnerability. Use the repository's **Security → Report a vulnerability** private advisory route. If that route is not available, contact a repository maintainer privately before publishing details.

Include:

- Awaaz Cursor version and Windows build
- Affected feature and reproduction steps
- Expected and actual security behavior
- A minimal synthetic proof of concept, if possible
- Whether the issue can expose a screenshot, transcript, API key, or another app's data

Never include real API keys, Credential Manager exports, personal screenshots, recordings, transcripts, or UI trees from someone else's device. Do not test against a provider, machine, or network you are not authorized to use.

We will acknowledge a report, assess impact, coordinate a fix and disclosure, and credit the reporter with their permission. No bug bounty is currently offered.

## Security architecture

Awaaz Cursor processes highly sensitive screen and microphone data. Its core boundaries are:

- **No automation:** the application has no code path that sends clicks or keystrokes. Read-only hooks always call the next hook.
- **Memory-only sessions:** screenshots, UI trees, audio, and transcripts are bounded in memory and discarded after use. Session history keeps only the last 20 transcripts, answers, and steps in memory.
- **Secret storage:** provider keys live in Windows Credential Manager under explicit targets. The frontend cannot read them back, and settings/log serialization excludes them.
- **Sensitive-screen refusal:** blocked process names and secure/password input fail closed. Secure input drops the screenshot and blanks private element content.
- **Untrusted screen data:** UI text is JSON-encapsulated and marked untrusted. Model output is schema-validated, checked for unsafe multilingual instructions, and resolved only against the current safe UI context.
- **Network isolation:** cloud endpoints require public addresses, DNS pinning, TLS, no redirects, no environment proxy, bounded bodies, and timeouts. Local-only mode permits loopback only for configured OpenAI-compatible endpoints.
- **Least-privilege IPC:** Tauri capabilities enumerate individual commands. The overlay is receive-only, the asset protocol is disabled, and the CSP disallows inline script.
- **Safe diagnostics:** logs contain only validated identifiers, timings, counts, and fixed error codes. They rotate before exceeding 5 MB and retain one backup.

See [docs/privacy.md](docs/privacy.md) for data flow and [docs/architecture.md](docs/architecture.md) for trust boundaries.

## Known release limitations

- Provider quality, target-hit rate, and latency require live and recorded acceptance testing; automated unit tests do not prove those gates.
- Global hotkeys can conflict with other applications. A conflict must be reported with the hotkey and foreground app, without screen content.
- Windows SAPI voice quality depends on installed voices.
- The source tree does not contain a code-signing certificate or updater signing infrastructure. Verify any distributed installer against the publisher's documented signing identity.
- Local-only operation depends on the user's separately installed and configured model server; Awaaz Cursor does not download or execute models.

## Reporting a non-security problem

For usability bugs, use a normal GitHub issue after removing screen content, transcripts, paths, usernames, API keys, and other personal data. A timing-only diagnostic excerpt may be included when it contains no session content.
