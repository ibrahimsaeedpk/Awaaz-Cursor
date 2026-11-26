export type Language = "urdu" | "english" | "romanurdu";
export type ReplyLanguage = "auto" | Language;
export type ProviderKind = "llm" | "stt" | "tts";

export interface AppSettings {
  version: 1;
  uiLanguage: Language;
  replyLanguage: ReplyLanguage;
  sttLanguage: Language | null;
  hotkey: string;
  providers: {
    llm: "anthropic" | "gemini" | "openai_compatible";
    llmModel: string;
    stt: "uplift" | "openai_compatible";
    sttModel: string;
    tts: "uplift" | "windows_sapi";
    voiceId: string;
    openaiCompatibleBaseUrl: string | null;
  };
  voice: { rate: number };
  overlay: { dim: boolean; captionSize: number };
  privacy: {
    sendScreenshots: boolean;
    blockedApps: string[];
    localOnly: boolean;
    telemetry: boolean;
  };
  startWithWindows: boolean;
  onboardingComplete: boolean;
}

export type SessionPhase =
  | "idle"
  | "listening"
  | "transcribing"
  | "thinking"
  | "guiding"
  | "waiting"
  | "done"
  | "cancelled"
  | "error";
export type SessionOutcome = "completed" | "cancelled" | "failed";

export interface SessionHistoryEntry {
  sessionId: string;
  startedAtMs: number;
  endedAtMs: number;
  question: string;
  answer: string;
  summary: string;
  steps: string[];
  outcome: SessionOutcome;
  stepsCompleted: number;
}

export interface SessionSnapshot {
  sessionId: string | null;
  phase: SessionPhase;
  language: Language;
  transcript: string;
  summary: string;
  caption: string;
  step: number;
  totalSteps: number;
  canAdvance: boolean;
  canBack: boolean;
  canRepeat: boolean;
  canCancel: boolean;
  canRetry: boolean;
  paused: boolean;
  error: string | null;
  history: SessionHistoryEntry[];
}

export interface MicrophoneTest {
  durationMs: number;
  speechDetected: boolean;
  level: number;
}

export interface ProviderTestResult {
  provider: ProviderKind;
  ok: boolean;
  error: string | null;
}

export interface Copy {
  brand: string;
  eyebrow: string;
  welcomeTitle: string;
  welcomeBody: string;
  dataTitle: string;
  voiceData: string;
  screenData: string;
  answerData: string;
  storageData: string;
  consent: string;
  continue: string;
  settings: string;
  providers: string;
  preferences: string;
  privacy: string;
  llmKey: string;
  sttKey: string;
  ttsKey: string;
  saveKey: string;
  clearKey: string;
  keySaved: string;
  keyMissing: string;
  replyLanguage: string;
  sttLanguage: string;
  auto: string;
  urdu: string;
  english: string;
  romanUrdu: string;
  hotkey: string;
  screenshotToggle: string;
  localOnlyToggle: string;
  startToggle: string;
  dimToggle: string;
  captionSize: string;
  blockedApps: string;
  export: string;
  import: string;
  save: string;
  saved: string;
  error: string;
  loading: string;
  securityTitle: string;
  securityBody: string;
  sessionTitle: string;
  question: string;
  questionHint: string;
  ask: string;
  explain: string;
  askVoice: string;
  finishVoice: string;
  listeningHint: string;
  sessionIdle: string;
  phaseListening: string;
  phaseTranscribing: string;
  phaseThinking: string;
  phaseGuiding: string;
  phaseWaiting: string;
  phaseDone: string;
  phaseCancelled: string;
  phaseError: string;
  advance: string;
  back: string;
  repeat: string;
  cancel: string;
  retry: string;
  pause: string;
  resume: string;
  history: string;
  clearHistory: string;
  noHistory: string;
  tests: string;
  testProvider: string;
  testMicrophone: string;
  playVoiceSample: string;
  testPassed: string;
  testFailed: string;
  speechDetected: string;
  noSpeechDetected: string;
  saveBeforeTest: string;
  setupTitle: string;
  setupBody: string;
  finishSetup: string;
  tutorial: string;
  tutorialBody: string;
  voice: string;
  speechRate: string;
}
