import { useEffect, useRef, useState, type ChangeEvent, type FormEvent, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { copy } from "./i18n";
import type {
  AppSettings,
  Copy,
  Language,
  MicrophoneTest,
  ProviderKind,
  ProviderTestResult,
  SessionSnapshot,
} from "./types";
import "./App.css";

type Tab = "session" | "privacy" | "providers" | "preferences";
type KeyState = { value: string; saved: boolean | null };

const emptyKeys: Record<ProviderKind, KeyState> = {
  llm: { value: "", saved: null },
  stt: { value: "", saved: null },
  tts: { value: "", saved: null },
};

// Tauri rejects `invoke` with the command's error string, not an Error object.
function errorMessage(reason: unknown, fallback: string): string {
  if (typeof reason === "string" && reason.trim()) return reason;
  if (reason instanceof Error && reason.message) return reason.message;
  return fallback;
}

// The blocked-apps textarea is edited as raw lines; drop blank ones before the
// backend validates the list.
function prepareForSave(settings: AppSettings): AppSettings {
  return {
    ...settings,
    privacy: {
      ...settings.privacy,
      blockedApps: settings.privacy.blockedApps.map((app) => app.trim()).filter(Boolean),
    },
  };
}

export default function App() {
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [uiLanguage, setUiLanguage] = useState<Language>("urdu");
  const [tab, setTab] = useState<Tab>("session");
  const [session, setSession] = useState<SessionSnapshot | null>(null);
  const [question, setQuestion] = useState("");
  const [explain, setExplain] = useState(false);
  const [keys, setKeys] = useState(emptyKeys);
  const [providerTests, setProviderTests] = useState<Partial<Record<ProviderKind, ProviderTestResult>>>({});
  const [microphoneTest, setMicrophoneTest] = useState<MicrophoneTest | null>(null);
  const [consent, setConsent] = useState(false);
  const [onboardingStep, setOnboardingStep] = useState<"consent" | "setup" | "done">("done");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const importRef = useRef<HTMLInputElement>(null);
  const questionRef = useRef<HTMLTextAreaElement>(null);
  const t = copy[uiLanguage];
  const rtl = uiLanguage === "urdu";
  const languageTag = uiLanguage === "urdu" ? "ur" : uiLanguage === "romanurdu" ? "ur-Latn" : "en";

  useEffect(() => {
    document.documentElement.lang = languageTag;
  }, [languageTag]);

  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        let loaded: AppSettings | undefined;
        for (let attempt = 0; attempt < 20 && !loaded; attempt += 1) {
          try {
            loaded = await invoke<AppSettings>("get_settings");
          } catch {
            if (attempt === 19) throw new Error(t.error);
            await new Promise((resolve) => setTimeout(resolve, 50));
          }
        }
        if (!active || !loaded) return;
        setSettings(loaded);
        setUiLanguage(loaded.uiLanguage);
        setOnboardingStep(loaded.onboardingComplete ? "done" : "consent");
        setSession(await invoke<SessionSnapshot>("get_session_state"));
        const statuses = await Promise.all(
          (["llm", "stt", "tts"] as const).map(async (provider) => ({
            provider,
            saved: await invoke<boolean>("has_provider_key", { provider }),
          })),
        );
        if (!active) return;
        setKeys((current) => {
          const next = {
            llm: { ...current.llm },
            stt: { ...current.stt },
            tts: { ...current.tts },
          };
          for (const status of statuses) next[status.provider].saved = status.saved;
          return next;
        });
      } catch {
        if (active) setError(t.error);
      }
    })();
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];
    void (async () => {
      const bind = async <T,>(event: string, handler: (payload: T) => void) => {
        const unlisten = await listen<T>(event, (payload) => {
          if (active) handler(payload.payload);
        });
        if (active) unlisteners.push(unlisten);
        else unlisten();
      };
      await bind<SessionSnapshot>("session-state", setSession);
      await bind<void>("ask-requested", () => {
        setTab("session");
        questionRef.current?.focus();
      });
      await bind<void>("typed-fallback-requested", () => {
        setTab("session");
        questionRef.current?.focus();
      });
      await bind<string>("input-error", setError);
    })();
    return () => {
      active = false;
      for (const unlisten of unlisteners) unlisten();
    };
  }, []);

  async function run(action: () => Promise<void>, success = "") {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await action();
      if (success) setNotice(success);
    } catch (reason) {
      setError(errorMessage(reason, t.error));
    } finally {
      setBusy(false);
    }
  }

  function updateSettings(patch: Partial<AppSettings>) {
    setSettings((current) => (current ? { ...current, ...patch } : current));
  }

  async function persistSettings(next: AppSettings) {
    const saved = await invoke<AppSettings>("save_settings", { settings: prepareForSave(next) });
    setSettings(saved);
    return saved;
  }

  async function completeOnboarding() {
    if (!settings || !consent) return;
    await run(async () => {
      await persistSettings({ ...settings, uiLanguage, onboardingComplete: true });
      setOnboardingStep("setup");
    });
  }

  async function finishSetup() {
    if (!settings) return;
    await run(async () => {
      await persistSettings({ ...settings, uiLanguage });
      setOnboardingStep("done");
    });
  }

  async function startTutorial() {
    if (!settings) return;
    await run(async () => {
      await persistSettings({ ...settings, uiLanguage });
      setOnboardingStep("done");
      setTab("session");
      const question = uiLanguage === "urdu" ? "اسٹارٹ بٹن کہاں ہے؟" : "Where is the Start button?";
      await invoke("start_typed_session", { question, explain: false });
    });
  }

  function sessionCommand(command: string, args: Record<string, unknown> = {}) {
    void run(() => invoke(command, args));
  }

  async function startTyped(event: FormEvent) {
    event.preventDefault();
    const normalized = question.trim().replace(/\s+/gu, " ");
    if (!normalized || [...normalized].length > 2000) {
      setError(t.error);
      return;
    }
    await run(async () => {
      await invoke("start_typed_session", { question: normalized, explain });
      setQuestion("");
      setTab("session");
    });
  }

  async function testProvider(provider: ProviderKind) {
    await run(async () => {
      const result = await invoke<ProviderTestResult>("test_provider", { provider });
      setProviderTests((current) => ({ ...current, [provider]: result }));
      setNotice(result.ok ? t.testPassed : result.error || t.testFailed);
    });
  }

  async function testMicrophone() {
    await run(async () => {
      const result = await invoke<MicrophoneTest>("test_microphone");
      setMicrophoneTest(result);
      setNotice(result.speechDetected ? t.speechDetected : t.noSpeechDetected);
    });
  }

  async function clearHistory() {
    await run(async () => {
      const snapshot = await invoke<SessionSnapshot>("clear_history");
      setSession(snapshot);
    });
  }

  async function saveKey(provider: ProviderKind) {
    const value = keys[provider].value;
    if (!value) return;
    await run(async () => {
      // Tauri v2 maps the Rust `api_key` argument to camelCase `apiKey`.
      await invoke("set_provider_key", { provider, apiKey: value });
      setKeys((current) => ({
        ...current,
        [provider]: { value: "", saved: true },
      }));
    });
  }

  async function clearKey(provider: ProviderKind) {
    await run(async () => {
      await invoke("clear_provider_key", { provider });
      setKeys((current) => ({
        ...current,
        [provider]: { value: "", saved: false },
      }));
    });
  }

  async function saveAll() {
    if (!settings) return;
    await run(async () => {
      await persistSettings({ ...settings, uiLanguage });
    }, t.saved);
  }

  function exportSettings() {
    void run(async () => {
      const json = await invoke<string>("export_settings");
      const url = URL.createObjectURL(new Blob([json], { type: "application/json" }));
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = "awaaz-cursor-settings.json";
      anchor.click();
      URL.revokeObjectURL(url);
    });
  }

  async function importSettings(event: ChangeEvent<HTMLInputElement>) {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = "";
    if (!file) return;
    if (file.size > 64 * 1024) {
      setError(t.error);
      return;
    }
    await run(async () => {
      const json = await file.text();
      const imported = await invoke<AppSettings>("import_settings", { json });
      setSettings(imported);
      setUiLanguage(imported.uiLanguage);
    }, t.saved);
  }

  if (!settings) {
    return (
      <main className="shell loading-shell" dir={rtl ? "rtl" : "ltr"} lang={languageTag}>
        <p role="status">{error || t.loading}</p>
        {error && (
          <button type="button" onClick={() => window.location.reload()}>
            {t.error}
          </button>
        )}
      </main>
    );
  }

  if (!settings.onboardingComplete || onboardingStep !== "done") {
    return (
      <main className="shell onboarding" dir={rtl ? "rtl" : "ltr"} lang={languageTag}>
        <header className="topbar">
          <div className="brand-mark" aria-hidden="true">آ</div>
          <div>
            <p className="eyebrow">{t.eyebrow}</p>
            <h1>{t.brand}</h1>
          </div>
          <LanguageSwitch value={uiLanguage} onChange={setUiLanguage} />
        </header>

        {onboardingStep === "consent" && (
        <section className="consent-card" aria-labelledby="welcome-title">
          <h2 id="welcome-title">{t.welcomeTitle}</h2>
          <p className="lead">{t.welcomeBody}</p>

          <div className="data-table" role="table" aria-label={t.dataTitle}>
            <h3>{t.dataTitle}</h3>
            <div role="row"><span role="cell">STT</span><p role="cell">{t.voiceData}</p></div>
            <div role="row"><span role="cell">UI</span><p role="cell">{t.screenData}</p></div>
            <div role="row"><span role="cell">TTS</span><p role="cell">{t.answerData}</p></div>
            <div role="row"><span role="cell">LOCK</span><p role="cell">{t.storageData}</p></div>
          </div>

          <label className="consent-row">
            <input
              type="checkbox"
              checked={consent}
              onChange={(event) => setConsent(event.currentTarget.checked)}
            />
            <span>{t.consent}</span>
          </label>

          <button
            className="primary"
            type="button"
            disabled={!consent || busy}
            onClick={() => void completeOnboarding()}
          >
            {t.continue}
          </button>
        </section>
        )}

        {onboardingStep === "setup" && (
          <section className="consent-card setup-card" aria-labelledby="setup-title">
            <h2 id="setup-title">{t.setupTitle}</h2>
            <p className="lead">{t.setupBody}</p>
            <div className="two-columns">
              <label className="field">
                <span>{t.voice}</span>
                <input
                  dir="ltr"
                  value={settings.providers.voiceId}
                  onChange={(event) =>
                    setSettings({
                      ...settings,
                      providers: { ...settings.providers, voiceId: event.currentTarget.value },
                    })
                  }
                />
              </label>
              <label className="field">
                <span>{t.speechRate}</span>
                <select
                  value={settings.voice.rate}
                  onChange={(event) =>
                    setSettings({ ...settings, voice: { rate: Number(event.currentTarget.value) } })
                  }
                >
                  <option value={0.8}>0.8×</option>
                  <option value={1}>1.0×</option>
                  <option value={1.2}>1.2×</option>
                </select>
              </label>
            </div>
            <div className="key-grid">
              {(["llm", "stt", "tts"] as const).map((provider) => (
                <KeyCard
                  key={provider}
                  provider={provider}
                  label={provider === "llm" ? t.llmKey : provider === "stt" ? t.sttKey : t.ttsKey}
                  state={keys[provider]}
                  busy={busy}
                  copy={t}
                  onChange={(value) =>
                    setKeys((current) => ({
                      ...current,
                      [provider]: { ...current[provider], value },
                    }))
                  }
                  onSave={() => void saveKey(provider)}
                  onClear={() => void clearKey(provider)}
                  onTest={() => void testProvider(provider)}
                  testResult={providerTests[provider]}
                />
              ))}
            </div>
            <div className="setup-checks">
              <p>{t.saveBeforeTest}</p>
              <div className="test-actions">
                <button type="button" disabled={busy} onClick={() => void saveAll()}>{t.save}</button>
                <button type="button" disabled={busy} onClick={() => void testMicrophone()}>{t.testMicrophone}</button>
                <button type="button" disabled={busy} onClick={() => sessionCommand("play_voice_sample")}>{t.playVoiceSample}</button>
              </div>
              {microphoneTest && (
                <p className="test-result passed" role="status">
                  {microphoneTest.speechDetected ? t.speechDetected : t.noSpeechDetected}
                  {" · "}
                  {Math.round(microphoneTest.level * 100)}%
                </p>
              )}
            </div>
            <div className="tutorial-card">
              <div>
                <h3>{t.tutorial}</h3>
                <p>{t.tutorialBody}</p>
              </div>
              <button type="button" disabled={busy} onClick={() => void startTutorial()}>{t.tutorial}</button>
            </div>
            <button className="primary" type="button" disabled={busy} onClick={() => void finishSetup()}>
              {t.finishSetup}
            </button>
          </section>
        )}
        <Status error={error} notice={notice} />
      </main>
    );
  }

  return (
    <main className="shell dashboard" dir={rtl ? "rtl" : "ltr"} lang={languageTag}>
      <header className="topbar">
        <div className="brand-lockup">
          <div className="brand-mark" aria-hidden="true">آ</div>
          <div>
            <p className="eyebrow">{t.eyebrow}</p>
            <h1>{t.brand}</h1>
          </div>
        </div>
        <LanguageSwitch value={uiLanguage} onChange={setUiLanguage} />
      </header>

      <nav className="tabs" aria-label={t.settings}>
        {(["session", "privacy", "providers", "preferences"] as const).map((item) => (
          <button
            key={item}
            type="button"
            aria-current={tab === item ? "page" : undefined}
            onClick={() => setTab(item)}
          >
            {item === "session" ? t.sessionTitle : t[item]}
          </button>
        ))}
      </nav>

      {tab === "session" && session && (
        <SessionPanel
          session={session}
          text={t}
          busy={busy}
          question={question}
          explain={explain}
          questionRef={questionRef}
          onQuestion={setQuestion}
          onExplain={setExplain}
          onStart={startTyped}
          onCommand={sessionCommand}
          onClearHistory={() => void clearHistory()}
        />
      )}

      {tab === "privacy" && (
        <section className="panel" aria-labelledby="privacy-title">
          <div className="security-callout">
            <div>
              <h2 id="privacy-title">{t.securityTitle}</h2>
              <p>{t.securityBody}</p>
            </div>
            <span className="security-badge">LOCAL-FIRST</span>
          </div>
          <Toggle
            label={t.screenshotToggle}
            checked={settings.privacy.sendScreenshots}
            onChange={(checked) =>
              setSettings({
                ...settings,
                privacy: { ...settings.privacy, sendScreenshots: checked },
              })
            }
          />
          <Toggle
            label={t.localOnlyToggle}
            checked={settings.privacy.localOnly}
            onChange={(checked) =>
              setSettings({
                ...settings,
                privacy: { ...settings.privacy, localOnly: checked },
              })
            }
          />
          <Toggle
            label={t.startToggle}
            checked={settings.startWithWindows}
            onChange={(checked) => updateSettings({ startWithWindows: checked })}
          />
          <label className="field">
            <span>{t.blockedApps}</span>
            <textarea
              rows={6}
              value={settings.privacy.blockedApps.join("\n")}
              onChange={(event) =>
                setSettings({
                  ...settings,
                  privacy: {
                    ...settings.privacy,
                    blockedApps: event.currentTarget.value.split("\n"),
                  },
                })
              }
            />
          </label>
        </section>
      )}

      {tab === "providers" && (
        <section className="panel" aria-labelledby="providers-title">
          <h2 id="providers-title">{t.providers}</h2>
          <div className="provider-grid">
            <label className="field">
              <span>LLM</span>
              <select
                value={settings.providers.llm}
                onChange={(event) =>
                  setSettings({
                    ...settings,
                    providers: {
                      ...settings.providers,
                      llm: event.currentTarget.value as AppSettings["providers"]["llm"],
                    },
                  })
                }
              >
                <option value="anthropic">Anthropic</option>
                <option value="gemini">Google Gemini</option>
                <option value="openai_compatible">OpenAI-compatible</option>
              </select>
            </label>
            <label className="field">
              <span>LLM model</span>
              <input
                value={settings.providers.llmModel}
                onChange={(event) =>
                  setSettings({
                    ...settings,
                    providers: { ...settings.providers, llmModel: event.currentTarget.value },
                  })
                }
              />
            </label>
            <label className="field">
              <span>STT</span>
              <select
                value={settings.providers.stt}
                onChange={(event) =>
                  setSettings({
                    ...settings,
                    providers: {
                      ...settings.providers,
                      stt: event.currentTarget.value as AppSettings["providers"]["stt"],
                    },
                  })
                }
              >
                <option value="uplift">Uplift</option>
                <option value="openai_compatible">OpenAI-compatible</option>
              </select>
            </label>
            <label className="field">
              <span>STT model</span>
              <input
                value={settings.providers.sttModel}
                onChange={(event) =>
                  setSettings({
                    ...settings,
                    providers: { ...settings.providers, sttModel: event.currentTarget.value },
                  })
                }
              />
            </label>
            <label className="field">
              <span>TTS</span>
              <select
                value={settings.providers.tts}
                onChange={(event) =>
                  setSettings({
                    ...settings,
                    providers: {
                      ...settings.providers,
                      tts: event.currentTarget.value as AppSettings["providers"]["tts"],
                    },
                  })
                }
              >
                <option value="uplift">Uplift</option>
                <option value="windows_sapi">Windows SAPI</option>
              </select>
            </label>
            <label className="field">
              <span>{t.voice}</span>
              <input
                value={settings.providers.voiceId}
                onChange={(event) =>
                  setSettings({
                    ...settings,
                    providers: { ...settings.providers, voiceId: event.currentTarget.value },
                  })
                }
              />
            </label>
          </div>

          {(settings.providers.llm === "openai_compatible" ||
            settings.providers.stt === "openai_compatible" ||
            settings.privacy.localOnly) && (
            <label className="field endpoint-field">
              <span>OpenAI-compatible base URL</span>
              <input
                dir="ltr"
                inputMode="url"
                value={settings.providers.openaiCompatibleBaseUrl ?? ""}
                onChange={(event) =>
                  setSettings({
                    ...settings,
                    providers: {
                      ...settings.providers,
                      openaiCompatibleBaseUrl: event.currentTarget.value || null,
                    },
                  })
                }
              />
            </label>
          )}

          <div className="key-grid">
            {(["llm", "stt", "tts"] as const).map((provider) => (
              <KeyCard
                key={provider}
                provider={provider}
                label={provider === "llm" ? t.llmKey : provider === "stt" ? t.sttKey : t.ttsKey}
                state={keys[provider]}
                busy={busy}
                copy={t}
                onChange={(value) =>
                  setKeys((current) => ({
                    ...current,
                    [provider]: { ...current[provider], value },
                  }))
                }
                onSave={() => void saveKey(provider)}
                onClear={() => void clearKey(provider)}
                onTest={() => void testProvider(provider)}
                testResult={providerTests[provider]}
              />
            ))}
          </div>

          <section className="service-tests" aria-labelledby="service-tests-title">
            <div>
              <h3 id="service-tests-title">{t.tests}</h3>
              <p>{t.saveBeforeTest}</p>
            </div>
            <div className="test-actions">
              <button type="button" disabled={busy} onClick={() => void testMicrophone()}>
                {t.testMicrophone}
              </button>
              <button type="button" disabled={busy} onClick={() => sessionCommand("play_voice_sample")}>
                {t.playVoiceSample}
              </button>
            </div>
            {microphoneTest && (
              <p className="test-result passed" role="status">
                {microphoneTest.speechDetected ? t.speechDetected : t.noSpeechDetected}
                {" · "}
                {Math.round(microphoneTest.level * 100)}%
              </p>
            )}
          </section>
        </section>
      )}

      {tab === "preferences" && (
        <section className="panel" aria-labelledby="preferences-title">
          <h2 id="preferences-title">{t.preferences}</h2>
          <div className="two-columns">
            <label className="field">
              <span>{t.replyLanguage}</span>
              <select
                value={settings.replyLanguage}
                onChange={(event) =>
                  updateSettings({
                    replyLanguage: event.currentTarget.value as AppSettings["replyLanguage"],
                  })
                }
              >
                <option value="auto">{t.auto}</option>
                <option value="urdu">{t.urdu}</option>
                <option value="english">{t.english}</option>
                <option value="romanurdu">{t.romanUrdu}</option>
              </select>
            </label>
            <label className="field">
              <span>{t.sttLanguage}</span>
              <select
                value={settings.sttLanguage ?? "auto"}
                onChange={(event) =>
                  updateSettings({
                    sttLanguage: event.currentTarget.value === "auto"
                      ? null
                      : event.currentTarget.value as AppSettings["sttLanguage"],
                  })
                }
              >
                <option value="auto">{t.auto}</option>
                <option value="urdu">{t.urdu}</option>
                <option value="english">{t.english}</option>
                <option value="romanurdu">{t.romanUrdu}</option>
              </select>
            </label>
            <label className="field">
              <span>{t.hotkey}</span>
              <input
                dir="ltr"
                value={settings.hotkey}
                onChange={(event) => updateSettings({ hotkey: event.currentTarget.value })}
              />
            </label>
          </div>
          <Toggle
            label={t.dimToggle}
            checked={settings.overlay.dim}
            onChange={(checked) =>
              setSettings({ ...settings, overlay: { ...settings.overlay, dim: checked } })
            }
          />
          <label className="field range-field">
            <span>{t.captionSize}: {settings.overlay.captionSize}px</span>
            <input
              type="range"
              min={18}
              max={28}
              value={settings.overlay.captionSize}
              onChange={(event) =>
                setSettings({
                  ...settings,
                  overlay: { ...settings.overlay, captionSize: Number(event.currentTarget.value) },
                })
              }
            />
          </label>
          <label className="field">
            <span>{t.speechRate}</span>
            <select
              value={settings.voice.rate}
              onChange={(event) =>
                setSettings({ ...settings, voice: { rate: Number(event.currentTarget.value) } })
              }
            >
              <option value={0.8}>0.8×</option>
              <option value={1}>1.0×</option>
              <option value={1.2}>1.2×</option>
            </select>
          </label>
        </section>
      )}

      <footer className="actions">
        <div className="file-actions">
          <button type="button" disabled={busy} onClick={exportSettings}>{t.export}</button>
          <button type="button" disabled={busy} onClick={() => importRef.current?.click()}>
            {t.import}
          </button>
          <input
            ref={importRef}
            className="visually-hidden"
            type="file"
            accept="application/json,.json"
            onChange={(event) => void importSettings(event)}
          />
        </div>
        <button className="primary" type="button" disabled={busy} onClick={() => void saveAll()}>
          {t.save}
        </button>
      </footer>
      <Status error={error} notice={notice} />
    </main>
  );
}

function SessionPanel({
  session,
  text,
  busy,
  question,
  explain,
  questionRef,
  onQuestion,
  onExplain,
  onStart,
  onCommand,
  onClearHistory,
}: {
  session: SessionSnapshot;
  text: Copy;
  busy: boolean;
  question: string;
  explain: boolean;
  questionRef: RefObject<HTMLTextAreaElement | null>;
  onQuestion: (value: string) => void;
  onExplain: (value: boolean) => void;
  onStart: (event: FormEvent) => void;
  onCommand: (command: string, args?: Record<string, unknown>) => void;
  onClearHistory: () => void;
}) {
  const phases: Record<SessionSnapshot["phase"], string> = {
    idle: text.sessionIdle,
    listening: text.phaseListening,
    transcribing: text.phaseTranscribing,
    thinking: text.phaseThinking,
    guiding: text.phaseGuiding,
    waiting: text.phaseWaiting,
    done: text.phaseDone,
    cancelled: text.phaseCancelled,
    error: text.phaseError,
  };
  const listening = session.phase === "listening";
  const active = !["idle", "done", "cancelled", "error"].includes(session.phase);
  return (
    <div className="session-layout">
      <section className="panel session-panel" aria-labelledby="session-title">
        <div className="session-heading">
          <div>
            <p className="eyebrow">{phases[session.phase]}</p>
            <h2 id="session-title">{text.sessionTitle}</h2>
          </div>
          <button type="button" disabled={busy} onClick={() => onCommand("set_paused", { paused: !session.paused })}>
            {session.paused ? text.resume : text.pause}
          </button>
        </div>
        <form className="question-form" onSubmit={(event) => void onStart(event)}>
          <label className="field">
            <span>{text.question}</span>
            <textarea
              ref={questionRef}
              rows={3}
              maxLength={2000}
              value={question}
              placeholder={text.questionHint}
              onChange={(event) => onQuestion(event.currentTarget.value)}
            />
          </label>
          <label className="check-row">
            <input type="checkbox" checked={explain} onChange={(event) => onExplain(event.currentTarget.checked)} />
            <span>{text.explain}</span>
          </label>
          <div className="question-actions">
            <button className="primary" type="submit" disabled={busy || !question.trim()}>{text.ask}</button>
            {listening ? (
              <button type="button" disabled={busy} onClick={() => onCommand("finish_voice_session")}>
                {text.finishVoice}
              </button>
            ) : (
              <button type="button" disabled={busy || session.paused} onClick={() => onCommand("start_voice_session", { explain })}>
                {text.askVoice}
              </button>
            )}
          </div>
        </form>
        {listening && <p className="listening-hint" role="status">{text.listeningHint}</p>}
        {active && (
          <div className="guide-card" aria-live="polite">
            <div className="guide-meta">
              <span>{phases[session.phase]}</span>
              {session.totalSteps > 0 && <span>{session.step} / {session.totalSteps}</span>}
            </div>
            <p>{session.caption || session.summary}</p>
            <div className="guide-controls">
              <button type="button" disabled={busy || !session.canBack} onClick={() => onCommand("back_session")}>{text.back}</button>
              <button type="button" disabled={busy || !session.canRepeat} onClick={() => onCommand("repeat_session")}>{text.repeat}</button>
              <button className="primary" type="button" disabled={busy || !session.canAdvance} onClick={() => onCommand("advance_session")}>{text.advance}</button>
            </div>
          </div>
        )}
        {!active && session.caption && <p className="terminal-caption" aria-live="polite">{session.caption}</p>}
        <div className="session-controls">
          <button type="button" disabled={busy || !session.canCancel} onClick={() => onCommand("cancel_session")}>{text.cancel}</button>
          <button type="button" disabled={busy || !session.canRetry} onClick={() => onCommand("retry_session")}>{text.retry}</button>
        </div>
      </section>

      <aside className="panel history-panel" aria-labelledby="history-title">
        <div className="history-heading">
          <h2 id="history-title">{text.history}</h2>
          <button type="button" disabled={busy || !session.history.length} onClick={onClearHistory}>
            {text.clearHistory}
          </button>
        </div>
        {session.history.length === 0 ? (
          <p className="empty-history">{text.noHistory}</p>
        ) : (
          <ol className="history-list">
            {[...session.history].reverse().map((entry) => (
              <li key={entry.sessionId}>
                <time dateTime={new Date(entry.startedAtMs).toISOString()}>
                  {new Date(entry.startedAtMs).toLocaleString()}
                </time>
                <strong>{entry.question}</strong>
                {entry.summary && <p>{entry.summary}</p>}
              </li>
            ))}
          </ol>
        )}
      </aside>
    </div>
  );
}

function LanguageSwitch({ value, onChange }: { value: Language; onChange: (value: Language) => void }) {
  return (
    <div className="language-switch" role="group" aria-label="Interface language">
      {(["urdu", "english", "romanurdu"] as const).map((language) => (
        <button
          key={language}
          type="button"
          aria-pressed={value === language}
          onClick={() => onChange(language)}
        >
          {language === "urdu" ? "اردو" : language === "english" ? "English" : "Roman Urdu"}
        </button>
      ))}
    </div>
  );
}

function Toggle({ label, checked, onChange }: { label: string; checked: boolean; onChange: (value: boolean) => void }) {
  return (
    <label className="toggle-row">
      <span>{label}</span>
      <input type="checkbox" checked={checked} onChange={(event) => onChange(event.currentTarget.checked)} />
    </label>
  );
}

function KeyCard({
  provider,
  label,
  state,
  busy,
  copy: text,
  onChange,
  onSave,
  onClear,
  onTest,
  testResult,
}: {
  provider: ProviderKind;
  label: string;
  state: KeyState;
  busy: boolean;
  copy: Copy;
  onChange: (value: string) => void;
  onSave: () => void;
  onClear: () => void;
  onTest: () => void;
  testResult?: ProviderTestResult;
}) {
  return (
    <article className="key-card">
      <div className="key-heading">
        <h3>{label}</h3>
        <span className={state.saved ? "key-status saved" : "key-status"}>
          {state.saved ? text.keySaved : text.keyMissing}
        </span>
      </div>
      <input
        type="password"
        dir="ltr"
        autoComplete="off"
        spellCheck={false}
        aria-label={label}
        placeholder="••••••••••••"
        value={state.value}
        onChange={(event) => onChange(event.currentTarget.value)}
      />
      <div className="key-actions">
        <button type="button" disabled={busy || !state.value} onClick={onSave}>{text.saveKey}</button>
        <button type="button" disabled={busy || state.saved === false} onClick={onClear}>{text.clearKey}</button>
        <button type="button" disabled={busy} onClick={onTest}>{text.testProvider}</button>
      </div>
      {testResult && (
        <p className={testResult.ok ? "test-result passed" : "test-result failed"} role="status">
          {testResult.ok ? text.testPassed : testResult.error || text.testFailed}
        </p>
      )}
      <span className="visually-hidden">Credential account: {provider}</span>
    </article>
  );
}

function Status({ error, notice }: { error: string; notice: string }) {
  return (
    <div className="status-area">
      {error && <p className="error" role="alert">{error}</p>}
      {notice && <p className="notice" role="status">{notice}</p>}
    </div>
  );
}
