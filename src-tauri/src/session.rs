use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use awaaz_core_types::context::{HistoryItem, StepOutcome};
use awaaz_core_types::guide::{GuideMode, GuideResponse, GuideStep};
use awaaz_core_types::language::Language;
use awaaz_core_types::settings::{ReplyLanguage, TtsProvider};
use awaaz_core_types::target::Point;
use awaaz_providers::ProviderError;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::audio::{AudioPlayer, FixedPhraseCache, Microphone, network_error_phrase, speak_sapi};
use crate::capture::{CapturedContext, capture_context_mode};
use crate::diagnostics::{DiagnosticEvent, DiagnosticLog};
use crate::input::{InputActions, InputConfig};
use crate::overlay::{OverlayDisplay, OverlayManager};
use crate::providers::ProviderSet;
use crate::session_model::{
    SessionHistory, SessionHistoryEntry, SessionOutcome, SessionPhase, SessionSnapshot,
    error_message, generic_error, normalize_question, private_screen_message, retry_question,
    status_text,
};
use crate::settings_store::AppState;
use crate::target::{ResolvedTarget, refresh_target, resolve_target};

const COMMAND_QUEUE: usize = 32;
const REPEAT_DELAY: Duration = Duration::from_secs(20);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(12);
const AUDIO_STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
enum SessionCommand {
    StartVoice { explain: bool },
    FinishVoice,
    StartTyped { question: String, explain: bool },
    Cancel,
    Advance,
    Back,
    Repeat,
    Retry,
    SetPaused(bool),
}

#[derive(Clone)]
pub(crate) struct SessionController {
    app: AppHandle,
    commands: mpsc::Sender<SessionCommand>,
    snapshot: Arc<Mutex<SessionSnapshot>>,
    target: Arc<Mutex<Option<ResolvedTarget>>>,
    active_cancel: Arc<AtomicBool>,
    input_config: Arc<RwLock<InputConfig>>,
}

impl SessionController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: AppHandle,
        microphone: Arc<Microphone>,
        player: Arc<AudioPlayer>,
        overlay: Arc<OverlayManager>,
        input_config: Arc<RwLock<InputConfig>>,
        history: Arc<Mutex<SessionHistory>>,
        diagnostics: Arc<DiagnosticLog>,
        language: Language,
    ) -> Result<Self, String> {
        let (commands, receiver) = mpsc::channel(COMMAND_QUEUE);
        let snapshot = Arc::new(Mutex::new(SessionSnapshot::idle(language, false)));
        let target = Arc::new(Mutex::new(None));
        let active_cancel = Arc::new(AtomicBool::new(false));
        let phrase_cache = Arc::new(FixedPhraseCache::default());
        let controller = Self {
            app: app.clone(),
            commands,
            snapshot: Arc::clone(&snapshot),
            target: Arc::clone(&target),
            active_cancel: Arc::clone(&active_cancel),
            input_config: Arc::clone(&input_config),
        };
        let worker = SessionWorker {
            controller: controller.clone(),
            microphone,
            player,
            overlay,
            input_config,
            history,
            diagnostics,
            phrase_cache,
        };
        tauri::async_runtime::spawn(async move { worker.run(receiver).await });
        Ok(controller)
    }

    pub fn snapshot(&self) -> Result<SessionSnapshot, String> {
        let mut snapshot = self
            .snapshot
            .lock()
            .map_err(|_| "Session state is unavailable.".to_owned())?
            .clone();
        snapshot.paused = self
            .input_config
            .read()
            .map_err(|_| "Input configuration is unavailable.".to_owned())?
            .paused;
        let state = self.app.state::<AppState>();
        snapshot.history = state
            .history
            .lock()
            .map_err(|_| "Session history is unavailable.".to_owned())?
            .entries();
        Ok(snapshot)
    }

    pub fn refresh(&self) -> Result<(), String> {
        let snapshot = self.snapshot()?;
        self.publish(&snapshot)
    }

    fn dispatch(&self, command: SessionCommand) -> Result<(), String> {
        self.commands
            .try_send(command)
            .map_err(|_| "Awaaz Cursor is busy. Please try again.".to_owned())
    }

    pub fn start_typed(&self, question: String, explain: bool) -> Result<(), String> {
        let question = normalize_question(&question)?;
        self.dispatch(SessionCommand::StartTyped { question, explain })
    }

    pub fn start_voice(&self, explain: bool) -> Result<(), String> {
        self.dispatch(SessionCommand::StartVoice { explain })
    }

    pub fn finish_voice(&self) -> Result<(), String> {
        self.dispatch(SessionCommand::FinishVoice)
    }

    pub fn cancel(&self) -> Result<(), String> {
        self.active_cancel.store(true, Ordering::Release);
        self.dispatch(SessionCommand::Cancel)
    }

    pub fn advance(&self) -> Result<(), String> {
        self.dispatch(SessionCommand::Advance)
    }

    pub fn back(&self) -> Result<(), String> {
        self.dispatch(SessionCommand::Back)
    }

    pub fn repeat(&self) -> Result<(), String> {
        self.dispatch(SessionCommand::Repeat)
    }

    pub fn retry(&self) -> Result<(), String> {
        self.dispatch(SessionCommand::Retry)
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), String> {
        self.input_config
            .write()
            .map_err(|_| "Input configuration is unavailable.".to_owned())?
            .paused = paused;
        if paused {
            self.active_cancel.store(true, Ordering::Release);
        }
        self.dispatch(SessionCommand::SetPaused(paused))
    }

    pub fn request_typed_fallback(&self) {
        let _ = self.app.emit_to("main", "typed-fallback-requested", ());
        if let Some(window) = self.app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }

    fn publish(&self, snapshot: &SessionSnapshot) -> Result<(), String> {
        *self
            .snapshot
            .lock()
            .map_err(|_| "Session state is unavailable.".to_owned())? = snapshot.clone();
        let mut published = self.snapshot()?;
        published.paused = self
            .input_config
            .read()
            .map_err(|_| "Input configuration is unavailable.".to_owned())?
            .paused;
        self.app
            .emit("session-state", &published)
            .map_err(|_| "The session state could not be updated.".to_owned())
    }

    fn set_target(&self, target: Option<ResolvedTarget>) {
        if let Ok(mut current) = self.target.lock() {
            *current = target;
        }
    }

    fn target_at(&self, point: Point) -> bool {
        let snapshot = self.snapshot.lock().ok().map(|snapshot| snapshot.clone());
        let paused = self
            .input_config
            .read()
            .ok()
            .is_none_or(|config| config.paused);
        if paused || !snapshot.is_some_and(|snapshot| snapshot.phase == SessionPhase::Waiting) {
            return false;
        }
        self.target
            .lock()
            .ok()
            .and_then(|target| target.as_ref().map(|target| target.rect.contains(point)))
            .unwrap_or(false)
    }
}

pub(crate) struct InputActionsAdapter {
    controller: SessionController,
}

impl InputActionsAdapter {
    pub fn new(controller: SessionController) -> Arc<Self> {
        Arc::new(Self { controller })
    }
}

impl InputActions for InputActionsAdapter {
    fn voice_started(&self, explain: bool) {
        let _ = self.controller.start_voice(explain);
    }

    fn voice_finished(&self) {
        let _ = self.controller.finish_voice();
    }

    fn cancelled(&self) {
        let _ = self.controller.cancel();
    }

    fn advance(&self) {
        let _ = self.controller.advance();
    }

    fn back(&self) {
        let _ = self.controller.back();
    }

    fn repeat(&self) {
        let _ = self.controller.repeat();
    }

    fn typed_fallback(&self) {
        self.controller.request_typed_fallback();
    }

    fn pause_changed(&self, paused: bool) {
        let _ = self.controller.set_paused(paused);
    }

    fn target_at(&self, point: Point) -> bool {
        self.controller.target_at(point)
    }
}

#[derive(Clone)]
struct DisplayedStep {
    number: u16,
    guide: GuideStep,
    target: Option<ResolvedTarget>,
}

struct ActiveSession {
    id: String,
    started_at_ms: i64,
    cancel: Arc<AtomicBool>,
    recording: bool,
    capture_task: Option<JoinHandle<Result<CapturedContext, String>>>,
    question: String,
    language: Language,
    explain: bool,
    history: Vec<HistoryItem>,
    guide: Option<GuideResponse>,
    current: Option<DisplayedStep>,
    previous: Vec<DisplayedStep>,
    rejected_targets: u8,
    steps_completed: u16,
    repeated: bool,
    finished: bool,
    monitor: Option<awaaz_core_types::target::MonitorGeometry>,
    cursor: Option<(i32, i32)>,
}

impl ActiveSession {
    fn new(language: Language, explain: bool, cancel: Arc<AtomicBool>) -> Self {
        cancel.store(false, Ordering::Release);
        Self {
            id: format!("s_{}", uuid::Uuid::new_v4().simple()),
            started_at_ms: unix_ms(),
            cancel,
            recording: false,
            capture_task: None,
            question: String::new(),
            language,
            explain,
            history: Vec::new(),
            guide: None,
            current: None,
            previous: Vec::new(),
            rejected_targets: 0,
            steps_completed: 0,
            repeated: false,
            finished: false,
            monitor: None,
            cursor: None,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

struct SessionWorker {
    controller: SessionController,
    microphone: Arc<Microphone>,
    player: Arc<AudioPlayer>,
    overlay: Arc<OverlayManager>,
    input_config: Arc<RwLock<InputConfig>>,
    history: Arc<Mutex<SessionHistory>>,
    diagnostics: Arc<DiagnosticLog>,
    phrase_cache: Arc<FixedPhraseCache>,
}

impl SessionWorker {
    async fn run(self, mut commands: mpsc::Receiver<SessionCommand>) -> Result<(), String> {
        let mut active: Option<ActiveSession> = None;
        loop {
            let waiting = active
                .as_ref()
                .is_some_and(|session| session.current.is_some() && !session.finished);
            let command = if waiting && !active.as_ref().is_some_and(|session| session.repeated) {
                tokio::select! {
                    command = commands.recv() => command,
                    _ = tokio::time::sleep(REPEAT_DELAY) => Some(SessionCommand::Repeat),
                }
            } else {
                commands.recv().await
            };
            let Some(command) = command else {
                if let Some(session) = active {
                    self.end_session(
                        session,
                        SessionPhase::Cancelled,
                        SessionOutcome::Cancelled,
                        "",
                    )
                    .await;
                }
                return Ok(());
            };
            let result = match command {
                SessionCommand::StartVoice { explain } => {
                    if let Some(previous) = active.take() {
                        self.end_session(
                            previous,
                            SessionPhase::Cancelled,
                            SessionOutcome::Cancelled,
                            "",
                        )
                        .await;
                    }
                    let language = self
                        .controller
                        .snapshot()
                        .map(|state| state.language)
                        .unwrap_or(Language::Urdu);
                    match self.begin_voice(explain).await {
                        Ok(session) => {
                            active = Some(session);
                            Ok(())
                        }
                        Err(error) => {
                            self.show_error(&error, language).await;
                            Err(error)
                        }
                    }
                }
                SessionCommand::StartTyped { question, explain } => {
                    if let Some(session) = active.as_mut() {
                        if retry_question(&question) && session.current.is_some() {
                            self.retry(session).await
                        } else {
                            if let Some(previous) = active.take() {
                                self.end_session(
                                    previous,
                                    SessionPhase::Cancelled,
                                    SessionOutcome::Cancelled,
                                    "",
                                )
                                .await;
                            }
                            match self.begin_typed(question, explain).await {
                                Ok(session) => {
                                    active = Some(session);
                                    Ok(())
                                }
                                Err(error) => {
                                    let language = self
                                        .controller
                                        .snapshot()
                                        .map(|state| state.language)
                                        .unwrap_or(Language::Urdu);
                                    self.show_error(&error, language).await;
                                    Err(error)
                                }
                            }
                        }
                    } else {
                        match self.begin_typed(question, explain).await {
                            Ok(session) => {
                                active = Some(session);
                                Ok(())
                            }
                            Err(error) => {
                                let language = self
                                    .controller
                                    .snapshot()
                                    .map(|state| state.language)
                                    .unwrap_or(Language::Urdu);
                                self.show_error(&error, language).await;
                                Err(error)
                            }
                        }
                    }
                }
                SessionCommand::FinishVoice => match active.as_mut() {
                    Some(session) if session.recording => self.finish_voice(session).await,
                    _ => Ok(()),
                },
                SessionCommand::Cancel => {
                    if let Some(session) = active.take() {
                        self.end_session(
                            session,
                            SessionPhase::Cancelled,
                            SessionOutcome::Cancelled,
                            "",
                        )
                        .await;
                    } else {
                        self.controller.set_target(None);
                        let _ = self.overlay.hide_all();
                        let snapshot = self.controller.snapshot()?;
                        self.controller.publish(&snapshot)?;
                    }
                    Ok(())
                }
                SessionCommand::Advance => match active.as_mut() {
                    Some(session) if session.current.is_some() => self.advance(session).await,
                    _ => Ok(()),
                },
                SessionCommand::Back => match active.as_mut() {
                    Some(session) if session.current.is_some() => self.back(session).await,
                    _ => Ok(()),
                },
                SessionCommand::Repeat => match active.as_mut() {
                    Some(session) if session.current.is_some() => self.repeat(session).await,
                    _ => Ok(()),
                },
                SessionCommand::Retry => match active.as_mut() {
                    Some(session) if session.current.is_some() => self.retry(session).await,
                    _ => Ok(()),
                },
                SessionCommand::SetPaused(paused) => {
                    if paused {
                        if let Some(session) = active.take() {
                            self.end_session(
                                session,
                                SessionPhase::Cancelled,
                                SessionOutcome::Cancelled,
                                "",
                            )
                            .await;
                        }
                    }
                    let mut snapshot = self.controller.snapshot()?;
                    snapshot.paused = paused;
                    snapshot.can_cancel = !paused
                        && !matches!(
                            snapshot.phase,
                            SessionPhase::Idle
                                | SessionPhase::Done
                                | SessionPhase::Cancelled
                                | SessionPhase::Error
                        );
                    self.controller.publish(&snapshot)?;
                    Ok(())
                }
            };
            if let Err(error) = result {
                let language = active
                    .as_ref()
                    .map(|session| session.language)
                    .or_else(|| {
                        self.controller
                            .snapshot()
                            .ok()
                            .map(|snapshot| snapshot.language)
                    })
                    .unwrap_or(Language::Urdu);
                if let Some(session) = active.take() {
                    self.end_session(session, SessionPhase::Error, SessionOutcome::Failed, &error)
                        .await;
                }
                if is_network_error(&error) {
                    self.announce_network_error(language).await;
                }
            } else if active.as_ref().is_some_and(|session| session.finished) {
                let session = active.take().expect("an active session exists");
                let outcome = if session.cancel.load(Ordering::Acquire) {
                    SessionOutcome::Cancelled
                } else {
                    SessionOutcome::Completed
                };
                self.end_session(session, SessionPhase::Done, outcome, "")
                    .await;
            }
        }
    }

    async fn begin_voice(&self, explain: bool) -> Result<ActiveSession, String> {
        let state = self.controller.app.state::<AppState>();
        let settings = state.settings_snapshot()?;
        self.ensure_ready(&settings)?;
        let mut session = ActiveSession::new(
            settings.ui_language,
            explain,
            Arc::clone(&self.controller.active_cancel),
        );
        let microphone = Arc::clone(&self.microphone);
        let cancel = Arc::clone(&session.cancel);
        let started = tokio::task::spawn_blocking(move || microphone.start()).await;
        match started {
            Ok(Ok(())) => session.recording = true,
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err("The microphone could not be started.".to_owned()),
        }
        if cancel.load(Ordering::Acquire) {
            session.recording = false;
            let _ = tokio::task::spawn_blocking({
                let microphone = Arc::clone(&self.microphone);
                move || microphone.stop()
            })
            .await;
            return Err("The session was cancelled.".to_owned());
        }
        let capture_settings = settings.clone();
        let capture_language = settings.ui_language;
        session.capture_task = Some(tokio::spawn(async move {
            tokio::task::spawn_blocking(move || {
                capture_context_mode(&capture_settings, "", capture_language, explain)
            })
            .await
            .map_err(|_| "Screen capture could not be completed.".to_owned())?
        }));
        self.remember_cursor(&mut session);
        self.update_phase(&session, SessionPhase::Listening, "")
            .await?;
        self.diagnostic(&session, "capture", "", 0, true, 0, false, "");
        Ok(session)
    }

    async fn begin_typed(&self, question: String, explain: bool) -> Result<ActiveSession, String> {
        let state = self.controller.app.state::<AppState>();
        let settings = state.settings_snapshot()?;
        self.ensure_ready(&settings)?;
        let language = match settings.reply_language {
            ReplyLanguage::Auto => detect_typed_language(&question).unwrap_or(settings.ui_language),
            selected => match selected {
                ReplyLanguage::Urdu => Language::Urdu,
                ReplyLanguage::English => Language::English,
                ReplyLanguage::RomanUrdu => Language::RomanUrdu,
                ReplyLanguage::Auto => unreachable!(),
            },
        };
        let mut session = ActiveSession::new(
            language,
            explain,
            Arc::clone(&self.controller.active_cancel),
        );
        session.question = question;
        self.remember_cursor(&mut session);
        self.update_phase(&session, SessionPhase::Thinking, "")
            .await?;
        self.plan(&mut session, true).await?;
        Ok(session)
    }

    fn ensure_ready(
        &self,
        settings: &awaaz_core_types::settings::AppSettings,
    ) -> Result<(), String> {
        if self
            .input_config
            .read()
            .map_err(|_| "Input configuration is unavailable.".to_owned())?
            .paused
        {
            return Err("Awaaz Cursor is paused.".to_owned());
        }
        if !settings.onboarding_complete {
            return Err("Complete setup before asking for help.".to_owned());
        }
        settings
            .validate()
            .map_err(|error| format!("Settings validation failed: {error}"))
    }

    async fn finish_voice(&self, session: &mut ActiveSession) -> Result<(), String> {
        if session.is_cancelled() {
            return Err("The session was cancelled.".to_owned());
        }
        self.update_phase(session, SessionPhase::Transcribing, "")
            .await?;
        let microphone = Arc::clone(&self.microphone);
        let wav = tokio::time::timeout(
            AUDIO_STOP_TIMEOUT,
            tokio::task::spawn_blocking(move || microphone.stop()),
        )
        .await
        .map_err(|_| "The microphone could not be stopped.".to_owned())?
        .map_err(|_| "The microphone could not be stopped.".to_owned())??;
        session.recording = false;
        let state = self.controller.app.state::<AppState>();
        let settings = state.settings_snapshot()?;
        let providers = ProviderSet::new(&settings, &state.secrets)?;
        let capture_task = session.capture_task.take();
        let capture_future = async move {
            let Some(task) = capture_task else {
                return Ok(None);
            };
            match tokio::time::timeout(CAPTURE_TIMEOUT, task).await {
                Ok(Ok(result)) => result.map(Some),
                Ok(Err(_)) => Err("Screen capture could not be completed.".to_owned()),
                Err(_) => Err("Screen capture timed out.".to_owned()),
            }
        };
        let stt_options = providers.stt_options();
        let stt_future = await_cancellable(
            providers.stt().transcribe(&wav, &stt_options),
            &session.cancel,
        );
        let (capture, transcript) = await_cancellable(
            async { tokio::join!(capture_future, stt_future) },
            &session.cancel,
        )
        .await
        .map_err(|_| "The session was cancelled.".to_owned())?;
        let capture = capture?;
        let transcript = transcript
            .map_err(|_| "The session was cancelled.".to_owned())?
            .map_err(provider_session_error)?;
        let spoken_language = resolve_spoken_language(
            stt_options.language,
            transcript.language,
            settings.ui_language,
        );
        if matches!(
            settings.providers.stt,
            awaaz_core_types::settings::SttProvider::Uplift
        ) && spoken_language == Language::English
        {
            return Err("Uplift Urdu transcription does not support English. Select an English-capable STT provider.".to_owned());
        }
        session.language = settings.reply_language.resolve(spoken_language);
        session.question = normalize_question(&transcript.text)?;
        if let Some(captured) = capture {
            session.monitor = Some(captured.context.monitor);
            session.cursor = Some((captured.context.cursor.x, captured.context.cursor.y));
        }
        self.diagnostic(session, "stt", providers.stt().id(), 0, true, 0, false, "");
        self.plan(session, true).await
    }

    async fn plan(&self, session: &mut ActiveSession, allow_target: bool) -> Result<(), String> {
        if session.is_cancelled() {
            return Err("The session was cancelled.".to_owned());
        }
        self.update_phase(session, SessionPhase::Thinking, "")
            .await?;
        let state = self.controller.app.state::<AppState>();
        let settings = state.settings_snapshot()?;
        let explain_question = if session.explain {
            match session.language {
                Language::Urdu => "میں کس چیز کی طرف اشارہ کر رہا ہوں؟ اسے آسان زبان میں سمجھائیں۔".to_owned(),
                Language::English => "What am I pointing at? Explain it simply.".to_owned(),
                Language::RomanUrdu => "Main kis cheez ki taraf ishara kar raha hoon? Is ko asaan zaban mein samjhaiin.".to_owned(),
            }
        } else {
            session.question.clone()
        };
        let capture_settings = settings.clone();
        let language = session.language;
        let explain = session.explain;
        let capture_future = async {
            tokio::time::timeout(
                CAPTURE_TIMEOUT,
                tokio::task::spawn_blocking(move || {
                    capture_context_mode(&capture_settings, &explain_question, language, explain)
                }),
            )
            .await
            .map_err(|_| "Screen capture timed out.".to_owned())?
            .map_err(|_| "Screen capture could not be completed.".to_owned())?
        };
        let captured = await_cancellable(capture_future, &session.cancel)
            .await
            .map_err(|_| "The session was cancelled.".to_owned())??;
        session.monitor = Some(captured.context.monitor);
        session.cursor = Some((captured.context.cursor.x, captured.context.cursor.y));
        let captured_for_target = captured.clone_for_target();
        let mut context = captured.context;
        context.history = session.history.clone();
        context = context
            .sanitize_for_provider()
            .map_err(|_| "The screen context could not be safely prepared.".to_owned())?;
        let had_image = context.image.is_some();
        let element_count = context.elements.len();
        if context.secure_input {
            let message = private_screen_message(session.language).to_owned();
            self.update_phase(session, SessionPhase::Done, &message)
                .await?;
            session.finished = true;
            self.diagnostic(
                session,
                "capture",
                "",
                0,
                true,
                element_count,
                false,
                "secure_input",
            );
            return Ok(());
        }
        let providers = ProviderSet::new(&settings, &state.secrets)?;
        let started = Instant::now();
        let guide = await_cancellable(
            providers.llm().guide(&context, &providers.llm_options()),
            &session.cancel,
        )
        .await
        .map_err(|_| "The session was cancelled.".to_owned())?
        .map_err(provider_session_error)?;
        let elapsed = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.diagnostic(
            session,
            "llm",
            providers.llm().id(),
            elapsed,
            true,
            element_count,
            had_image,
            "",
        );
        drop(context);
        session.guide = Some(guide.clone());
        session.repeated = false;
        match guide.mode {
            GuideMode::Guide => {
                let step = guide
                    .steps
                    .first()
                    .cloned()
                    .ok_or_else(|| "The guide did not include a step.".to_owned())?;
                let target = if allow_target && !session.explain {
                    let capture_settings = settings.clone();
                    let capture_for_target = captured_for_target;
                    let target_step = step.clone();
                    tokio::task::spawn_blocking(move || {
                        resolve_target(
                            &capture_for_target,
                            &target_step,
                            guide.confidence,
                            &capture_settings,
                        )
                    })
                    .await
                    .map_err(|_| "The guide target could not be resolved.".to_owned())??
                } else {
                    None
                };
                let number = session.steps_completed + 1;
                session.current = Some(DisplayedStep {
                    number,
                    guide: step,
                    target,
                });
                self.present(session).await?;
            }
            GuideMode::Explain | GuideMode::Clarify => {
                let text = if guide.summary.trim().is_empty() {
                    generic_error(session.language).to_owned()
                } else {
                    guide.summary
                };
                session.current = None;
                session.finished = true;
                self.update_phase(session, SessionPhase::Done, &text)
                    .await?;
                let _ = self.speak(session, &text).await;
            }
            GuideMode::Refuse => {
                let text = guide
                    .refusal
                    .unwrap_or_else(|| generic_error(session.language).to_owned());
                session.current = None;
                session.finished = true;
                self.update_phase(session, SessionPhase::Done, &text)
                    .await?;
                let _ = self.speak(session, &text).await;
            }
        }
        Ok(())
    }

    async fn present(&self, session: &mut ActiveSession) -> Result<(), String> {
        let current = session
            .current
            .clone()
            .ok_or_else(|| "No guide step is available.".to_owned())?;
        session.repeated = false;
        let mut caption = current.guide.caption.clone();
        let mut spoken = current.guide.say.clone();
        if current.target.is_none() && !current.guide.target.description.trim().is_empty() {
            caption = format!("{caption} — {}", current.guide.target.description);
            spoken = format!("{spoken} {}", current.guide.target.description);
        }
        self.controller.set_target(current.target.clone());
        self.update_phase(session, SessionPhase::Waiting, &caption)
            .await?;
        let _ = self.speak(session, &spoken).await;
        Ok(())
    }

    async fn speak(&self, session: &ActiveSession, text: &str) -> Result<(), String> {
        if text.trim().is_empty() || text.chars().count() > 2500 {
            return Err("The spoken guidance is invalid.".to_owned());
        }
        let state = self.controller.app.state::<AppState>();
        let settings = state.settings_snapshot()?;
        let started = Instant::now();
        let cached = if settings.providers.tts == TtsProvider::Uplift {
            self.phrase_cache
                .get(text, "uplift", &settings.providers.voice_id)
        } else {
            None
        };
        let result = if let Some(audio) = cached {
            self.play_audio(session, audio, settings.voice.rate).await
        } else if settings.providers.tts == TtsProvider::WindowsSapi {
            let cancel = Arc::clone(&session.cancel);
            let text = text.to_owned();
            let rate = settings.voice.rate;
            await_cancellable_result(
                tokio::task::spawn_blocking(move || speak_sapi(&text, rate, &cancel)),
                &session.cancel,
                "Speech was cancelled.",
                |_| "Windows speech synthesis failed.".to_owned(),
            )
            .await
        } else {
            let providers = ProviderSet::new(&settings, &state.secrets)?;
            let audio = await_cancellable(providers.synthesize(text), &session.cancel)
                .await
                .map_err(|_| "Speech was cancelled.".to_owned())?
                .map_err(provider_session_error)?;
            self.phrase_cache
                .store(text, "uplift", &settings.providers.voice_id, &audio);
            self.play_audio(session, audio, settings.voice.rate).await
        };
        let elapsed = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let code = if result.is_ok() { "" } else { "speech_failed" };
        self.diagnostic(
            session,
            "tts",
            if settings.providers.tts == TtsProvider::WindowsSapi {
                "windows_sapi"
            } else {
                "uplift"
            },
            elapsed,
            result.is_ok(),
            0,
            false,
            code,
        );
        result
    }

    async fn play_audio(
        &self,
        session: &ActiveSession,
        audio: awaaz_providers::SynthesizedAudio,
        rate: f32,
    ) -> Result<(), String> {
        let player = Arc::clone(&self.player);
        await_cancellable_result(
            tokio::task::spawn_blocking(move || player.play(&audio, rate)),
            &session.cancel,
            "Speech was cancelled.",
            |_| "Audio playback failed.".to_owned(),
        )
        .await?;
        let player = Arc::clone(&self.player);
        await_cancellable_result(
            tokio::task::spawn_blocking(move || player.wait()),
            &session.cancel,
            "Speech was cancelled.",
            |_| "Audio playback failed.".to_owned(),
        )
        .await
    }

    async fn advance(&self, session: &mut ActiveSession) -> Result<(), String> {
        let current = session
            .current
            .clone()
            .ok_or_else(|| "No guide step is available.".to_owned())?;
        session.history.push(HistoryItem {
            step: (session.history.len() + 1).min(255) as u8,
            instruction: current.guide.say.clone(),
            target_id: current.guide.target.element_id.clone(),
            outcome: StepOutcome::Done,
        });
        if session.history.len() > 20 {
            session.history.remove(0);
        }
        session.steps_completed = session.steps_completed.saturating_add(1);
        session.previous.push(current);
        session.current = None;
        self.controller.set_target(None);
        self.plan(session, true).await
    }

    async fn back(&self, session: &mut ActiveSession) -> Result<(), String> {
        let Some(mut previous) = session.previous.pop() else {
            return Ok(());
        };
        let state = self.controller.app.state::<AppState>();
        let settings = state.settings_snapshot()?;
        if let Some(target) = previous.target.as_ref() {
            let target = target.clone();
            let target_for_refresh = target.clone();
            previous.target =
                tokio::task::spawn_blocking(move || refresh_target(&target_for_refresh, &settings))
                    .await
                    .map_err(|_| "The previous target could not be checked.".to_owned())?
                    .map(|rect| {
                        rect.map(|rect| ResolvedTarget {
                            rect,
                            runtime_id: target.runtime_id.clone(),
                            identity: target.identity.clone(),
                        })
                    })?;
        }
        session.current = Some(previous);
        session.repeated = false;
        self.present(session).await
    }

    async fn repeat(&self, session: &mut ActiveSession) -> Result<(), String> {
        let current = session
            .current
            .clone()
            .ok_or_else(|| "No guide step is available.".to_owned())?;
        session.repeated = true;
        let text = if current.target.is_none() {
            format!("{} {}", current.guide.say, current.guide.target.description)
        } else {
            current.guide.say
        };
        self.speak(session, &text).await
    }

    async fn retry(&self, session: &mut ActiveSession) -> Result<(), String> {
        let current = session
            .current
            .clone()
            .ok_or_else(|| "No guide step is available.".to_owned())?;
        session.history.push(HistoryItem {
            step: (session.history.len() + 1).min(255) as u8,
            instruction: current.guide.say.clone(),
            target_id: current.guide.target.element_id.clone(),
            outcome: StepOutcome::Rejected,
        });
        if session.history.len() > 20 {
            session.history.remove(0);
        }
        session.rejected_targets = session.rejected_targets.saturating_add(1);
        session.current = None;
        self.controller.set_target(None);
        self.plan(session, session.rejected_targets < 2).await
    }

    async fn update_phase(
        &self,
        session: &ActiveSession,
        phase: SessionPhase,
        caption: &str,
    ) -> Result<(), String> {
        let mut snapshot = self.controller.snapshot()?;
        snapshot.session_id = Some(session.id.clone());
        snapshot.phase = phase;
        snapshot.language = session.language;
        snapshot.transcript = session.question.clone();
        snapshot.summary.clear();
        snapshot.caption = caption.to_owned();
        snapshot.error = None;
        snapshot.step = 0;
        snapshot.total_steps = 0;
        snapshot.can_advance = false;
        snapshot.can_back = false;
        snapshot.can_repeat = false;
        snapshot.can_retry = false;
        snapshot.can_cancel = true;
        if phase == SessionPhase::Waiting {
            if let Some(current) = &session.current {
                let total_steps = session.steps_completed
                    + session
                        .guide
                        .as_ref()
                        .map(|guide| guide.steps.len() as u16)
                        .unwrap_or(1)
                        .max(1);
                snapshot.set_waiting_step(
                    current.number,
                    total_steps,
                    !session.previous.is_empty(),
                );
            }
        }
        self.controller.publish(&snapshot)?;
        if let Some(monitor) = session.monitor {
            let cursor = session.cursor.unwrap_or((monitor.left, monitor.top));
            let target = self
                .controller
                .target
                .lock()
                .ok()
                .and_then(|target| target.as_ref().map(|target| target.rect));
            let settings = self
                .controller
                .app
                .state::<AppState>()
                .settings_snapshot()?;
            self.overlay.show(
                &self.controller.app,
                &snapshot,
                OverlayDisplay {
                    monitor,
                    cursor,
                    target,
                    dim: settings.overlay.dim,
                    caption_size: settings.overlay.caption_size,
                },
            )?;
        }
        Ok(())
    }

    async fn announce_network_error(&self, language: Language) {
        if self
            .input_config
            .read()
            .map(|config| config.paused)
            .unwrap_or(true)
        {
            return;
        }
        let state = self.controller.app.state::<AppState>();
        self.controller
            .active_cancel
            .store(false, Ordering::Release);
        let settings = state.settings_snapshot().unwrap_or_default();
        let phrase = network_error_phrase(language);
        let cached = if settings.providers.tts == TtsProvider::Uplift {
            self.phrase_cache
                .get(phrase, "uplift", &settings.providers.voice_id)
        } else {
            None
        };
        let cancel = Arc::clone(&self.controller.active_cancel);
        if let Some(audio) = cached {
            let player = Arc::clone(&self.player);
            let playback_cancel = Arc::clone(&cancel);
            let _ = await_cancellable_result(
                tokio::task::spawn_blocking(move || player.play(&audio, settings.voice.rate)),
                &playback_cancel,
                "Speech was cancelled.",
                |_| "Audio playback failed.".to_owned(),
            )
            .await;
            let player = Arc::clone(&self.player);
            let _ = await_cancellable_result(
                tokio::task::spawn_blocking(move || player.wait()),
                &cancel,
                "Speech was cancelled.",
                |_| "Audio playback failed.".to_owned(),
            )
            .await;
        } else {
            let text = phrase.to_owned();
            let speech_cancel = Arc::clone(&cancel);
            let _ = tokio::task::spawn_blocking(move || {
                speak_sapi(&text, settings.voice.rate, &speech_cancel)
            })
            .await;
        }
    }

    async fn show_error(&self, error: &str, language: Language) {
        let mut snapshot = self
            .controller
            .snapshot()
            .unwrap_or_else(|_| SessionSnapshot::idle(language, false));
        snapshot.phase = SessionPhase::Error;
        snapshot.language = language;
        snapshot.caption = error_message(error, language);
        snapshot.error = Some(snapshot.caption.clone());
        snapshot.can_cancel = false;
        let _ = self.controller.publish(&snapshot);
        let _ = self.overlay.hide_all();
    }

    async fn end_session(
        &self,
        session: ActiveSession,
        phase: SessionPhase,
        outcome: SessionOutcome,
        error: &str,
    ) {
        session.cancel.store(true, Ordering::Release);
        self.player.stop();
        if session.recording {
            let microphone = Arc::clone(&self.microphone);
            let _ = tokio::time::timeout(
                AUDIO_STOP_TIMEOUT,
                tokio::task::spawn_blocking(move || microphone.stop()),
            )
            .await;
        }
        if let Some(task) = &session.capture_task {
            task.abort();
        }
        let answer = session
            .guide
            .as_ref()
            .map(|guide| guide.summary.clone())
            .unwrap_or_default();
        let steps = session
            .guide
            .as_ref()
            .map(|guide| guide.steps.iter().map(|step| step.say.clone()).collect())
            .unwrap_or_default();
        let entry = SessionHistoryEntry {
            session_id: session.id.clone(),
            started_at_ms: session.started_at_ms,
            ended_at_ms: unix_ms(),
            question: session.question.clone(),
            answer: answer.clone(),
            summary: answer,
            steps,
            outcome,
            steps_completed: session.steps_completed,
        };
        if let Ok(mut history) = self.history.lock() {
            history.push(entry);
        }
        let mut snapshot = self
            .controller
            .snapshot()
            .unwrap_or_else(|_| SessionSnapshot::idle(session.language, false));
        snapshot.session_id = Some(session.id.clone());
        snapshot.phase = phase;
        snapshot.language = session.language;
        snapshot.caption = match phase {
            SessionPhase::Cancelled => status_text(phase, session.language).to_owned(),
            SessionPhase::Error => error_message(error, session.language),
            _ => String::new(),
        };
        snapshot.error = (phase == SessionPhase::Error).then(|| snapshot.caption.clone());
        snapshot.can_cancel = false;
        snapshot.can_advance = false;
        snapshot.can_back = false;
        snapshot.can_repeat = false;
        snapshot.can_retry = false;
        let _ = self.controller.publish(&snapshot);
        self.controller.set_target(None);
        self.diagnostic(
            &session,
            "session",
            "",
            unix_ms().saturating_sub(session.started_at_ms) as u64,
            phase != SessionPhase::Error,
            0,
            false,
            if phase == SessionPhase::Error {
                "session_failed"
            } else {
                ""
            },
        );
        if phase != SessionPhase::Done {
            let _ = self.overlay.hide_all();
        }
    }

    fn remember_cursor(&self, session: &mut ActiveSession) {
        if let Ok(monitor) = crate::foreground::monitor_under_cursor() {
            session.monitor = Some(monitor.geometry);
            session.cursor = Some((monitor.cursor.x, monitor.cursor.y));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn diagnostic(
        &self,
        session: &ActiveSession,
        stage: &'static str,
        provider: &'static str,
        elapsed_ms: u64,
        ok: bool,
        element_count: usize,
        had_image: bool,
        error_code: &'static str,
    ) {
        self.diagnostics.record(DiagnosticEvent {
            timestamp_ms: unix_ms(),
            session_id: session.id.clone(),
            stage,
            provider,
            elapsed_ms,
            ok,
            element_count,
            had_image,
            error_code,
        });
    }
}

async fn await_cancellable<F>(future: F, cancel: &AtomicBool) -> Result<F::Output, ()>
where
    F: std::future::Future,
{
    tokio::pin!(future);
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(());
        }
        match tokio::time::timeout(Duration::from_millis(50), &mut future).await {
            Ok(output) => return Ok(output),
            Err(_) => continue,
        }
    }
}

async fn await_cancellable_result<F, T, E>(
    future: F,
    cancel: &AtomicBool,
    cancelled_message: &'static str,
    map_error: impl FnOnce(E) -> String,
) -> Result<T, String>
where
    F: std::future::Future<Output = Result<Result<T, String>, E>>,
{
    match await_cancellable(future, cancel).await {
        Ok(Ok(Ok(value))) => Ok(value),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(error)) => Err(map_error(error)),
        Err(()) => Err(cancelled_message.to_owned()),
    }
}

fn provider_session_error(error: ProviderError) -> String {
    error.to_string()
}

fn is_network_error(error: &str) -> bool {
    matches!(
        error,
        "The provider could not be reached." | "The provider took too long to respond."
    )
}

fn resolve_spoken_language(
    configured: Option<Language>,
    detected: Option<Language>,
    fallback: Language,
) -> Language {
    configured.or(detected).unwrap_or(fallback)
}

fn detect_typed_language(text: &str) -> Option<Language> {
    if text
        .chars()
        .any(|character| ('\u{0600}'..='\u{06ff}').contains(&character))
    {
        Some(Language::Urdu)
    } else if text
        .chars()
        .any(|character| character.is_ascii_alphabetic())
    {
        Some(Language::English)
    } else {
        None
    }
}

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

#[cfg(test)]
mod tests {
    use super::{detect_typed_language, is_network_error, resolve_spoken_language};
    use awaaz_core_types::language::Language;

    #[test]
    fn locked_spoken_language_overrides_transcript_detection() {
        assert_eq!(
            resolve_spoken_language(
                Some(Language::Urdu),
                Some(Language::English),
                Language::Urdu
            ),
            Language::Urdu
        );
    }

    #[test]
    fn auto_detection_uses_transcript_then_ui_language() {
        assert_eq!(
            resolve_spoken_language(None, Some(Language::English), Language::Urdu),
            Language::English
        );
        assert_eq!(
            resolve_spoken_language(None, None, Language::RomanUrdu),
            Language::RomanUrdu
        );
    }

    #[test]
    fn typed_language_detection_is_conservative() {
        assert_eq!(
            detect_typed_language("Start kahan hai?"),
            Some(Language::English)
        );
        assert_eq!(
            detect_typed_language("اسٹار کہاں ہے؟"),
            Some(Language::Urdu)
        );
        assert_eq!(detect_typed_language("12345"), None);
    }

    #[test]
    fn only_connectivity_failures_request_the_spoken_fallback() {
        assert!(is_network_error("The provider could not be reached."));
        assert!(is_network_error("The provider took too long to respond."));
        assert!(!is_network_error("The provider API key is missing."));
        assert!(!is_network_error(
            "Awaaz Cursor cannot guide on a private screen."
        ));
    }
}
