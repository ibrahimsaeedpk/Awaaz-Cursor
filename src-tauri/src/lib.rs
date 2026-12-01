mod audio;
mod capture;
mod diagnostics;
mod foreground;
mod input;
mod overlay;
mod providers;
mod screenshot;
mod secrets;
mod session;
mod session_model;
mod settings_store;
mod startup;
mod target;
mod ui_prune;
mod uia;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use awaaz_core_types::context::{AppInfo, CursorPosition, ScreenContext};
use awaaz_core_types::language::Language;
use awaaz_core_types::settings::AppSettings;
use awaaz_core_types::target::MonitorGeometry;
use awaaz_providers::{LlmOptions, ProviderError, SttOptions, TtsOptions};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use zeroize::Zeroizing;

use crate::audio::{AudioPlayer, Microphone, MicrophoneTest, speak_sapi};
use crate::diagnostics::DiagnosticLog;
use crate::input::{InputConfig, InputHooks};
use crate::overlay::OverlayManager;
use crate::providers::{TtsBackend, create_llm, create_stt, create_tts};
use crate::secrets::{SecretProvider, SecretStore};
use crate::session::{InputActionsAdapter, SessionController};
use crate::session_model::{SessionHistory, SessionSnapshot};
use crate::settings_store::{AppState, SettingsStore};

// Longer than the LLM adapter's own 30 s budget, so its timeout error surfaces.
const PROVIDER_TEST_TIMEOUT: Duration = Duration::from_secs(35);
const MICROPHONE_TEST_TIMEOUT: Duration = Duration::from_secs(8);
const VOICE_SAMPLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderTestResult {
    provider: &'static str,
    ok: bool,
    error: Option<String>,
}

#[tauri::command]
fn get_settings(state: tauri::State<'_, AppState>) -> Result<AppSettings, String> {
    state.settings_snapshot()
}

#[tauri::command]
fn save_settings(
    state: tauri::State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    commit_settings(&state, settings)
}

#[tauri::command]
fn export_settings(state: tauri::State<'_, AppState>) -> Result<String, String> {
    serde_json::to_string_pretty(&state.settings_snapshot()?)
        .map_err(|_| "Settings could not be exported.".to_owned())
}

#[tauri::command]
fn import_settings(state: tauri::State<'_, AppState>, json: String) -> Result<AppSettings, String> {
    let imported = state.store.parse_import(&json)?;
    commit_settings(&state, imported)
}

fn commit_settings(state: &AppState, settings: AppSettings) -> Result<AppSettings, String> {
    settings
        .validate()
        .map_err(|error| format!("Settings validation failed: {error}"))?;
    let mut current = state
        .settings
        .lock()
        .map_err(|_| "Application settings are unavailable.".to_owned())?;
    let mut input = state
        .input_config
        .write()
        .map_err(|_| "Input configuration is unavailable.".to_owned())?;
    crate::startup::set_start_with_windows(settings.start_with_windows)?;
    if let Err(error) = state.store.save(&settings) {
        let _ = crate::startup::set_start_with_windows(current.start_with_windows);
        return Err(error);
    }
    input.hotkey = settings.hotkey.clone();
    *current = settings.clone();
    Ok(settings)
}

#[tauri::command]
fn set_provider_key(
    state: tauri::State<'_, AppState>,
    provider: String,
    api_key: String,
) -> Result<(), String> {
    let provider = SecretProvider::parse(&provider)?;
    let api_key = Zeroizing::new(api_key);
    state.secrets.set(provider, &api_key)
}

#[tauri::command]
fn clear_provider_key(state: tauri::State<'_, AppState>, provider: String) -> Result<(), String> {
    let provider = SecretProvider::parse(&provider)?;
    state.secrets.delete(provider)
}

#[tauri::command]
fn has_provider_key(state: tauri::State<'_, AppState>, provider: String) -> Result<bool, String> {
    let provider = SecretProvider::parse(&provider)?;
    state.secrets.has_key(provider)
}

#[tauri::command]
fn get_session_state(state: tauri::State<'_, AppState>) -> Result<SessionSnapshot, String> {
    state.session.snapshot()
}

#[tauri::command]
fn start_typed_session(
    state: tauri::State<'_, AppState>,
    question: String,
    explain: bool,
) -> Result<(), String> {
    state.session.start_typed(question, explain)
}

#[tauri::command]
fn start_voice_session(state: tauri::State<'_, AppState>, explain: bool) -> Result<(), String> {
    state.session.start_voice(explain)
}

#[tauri::command]
fn finish_voice_session(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.session.finish_voice()
}

#[tauri::command]
fn cancel_session(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.session.cancel()
}

#[tauri::command]
fn advance_session(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.session.advance()
}

#[tauri::command]
fn back_session(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.session.back()
}

#[tauri::command]
fn repeat_session(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.session.repeat()
}

#[tauri::command]
fn retry_session(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.session.retry()
}

#[tauri::command]
fn set_paused(state: tauri::State<'_, AppState>, paused: bool) -> Result<(), String> {
    state.session.set_paused(paused)
}

#[tauri::command]
fn clear_history(state: tauri::State<'_, AppState>) -> Result<SessionSnapshot, String> {
    state
        .history
        .lock()
        .map_err(|_| "Session history is unavailable.".to_owned())?
        .clear();
    state.session.refresh()?;
    // The UI replaces its session state with this value, so it must be a snapshot.
    state.session.snapshot()
}

#[tauri::command]
async fn test_microphone(state: tauri::State<'_, AppState>) -> Result<MicrophoneTest, String> {
    let microphone = Arc::clone(&state.microphone);
    tokio::time::timeout(
        MICROPHONE_TEST_TIMEOUT,
        tokio::task::spawn_blocking(move || microphone.test()),
    )
    .await
    .map_err(|_| "The microphone test timed out.".to_owned())?
    .map_err(|_| "The microphone test could not be completed.".to_owned())?
}

#[tauri::command]
async fn test_provider(
    state: tauri::State<'_, AppState>,
    provider: String,
) -> Result<ProviderTestResult, String> {
    let provider_kind = SecretProvider::parse(&provider)?;
    let settings = state.settings_snapshot()?;
    if !settings.onboarding_complete {
        return Err("Complete setup before testing providers.".to_owned());
    }
    let outcome: Result<(), String> = match provider_kind {
        SecretProvider::Llm => async {
            let llm = create_llm(&settings, &state.secrets)?;
            let context = ScreenContext {
                session_id: "provider-test".to_owned(),
                transcript: "Connectivity test only. Return a brief clarify response without using screen content."
                    .to_owned(),
                user_language: Language::English,
                app: AppInfo {
                    process: "awaaz-provider-test".to_owned(),
                    window_title: "Provider connectivity test".to_owned(),
                },
                cursor: CursorPosition { x: 0, y: 0 },
                monitor: MonitorGeometry {
                    left: 0,
                    top: 0,
                    width: 1920,
                    height: 1080,
                    scale: 1.0,
                },
                image: None,
                elements: Vec::new(),
                truncated: false,
                history: Vec::new(),
                secure_input: false,
            }
            .sanitize_for_provider()
            .map_err(|_| "The provider test context is invalid.".to_owned())?;
            tokio::time::timeout(
                PROVIDER_TEST_TIMEOUT,
                llm.guide(
                    &context,
                    &LlmOptions {
                        model: settings.providers.llm_model.clone(),
                    },
                ),
            )
            .await
            .map_err(|_| ProviderError::TimedOut.to_string())?
            .map(|_| ())
            .map_err(|error| error.to_string())
        }
        .await,
        SecretProvider::Stt => async {
            let stt = create_stt(&settings, &state.secrets)?;
            let microphone = Arc::clone(&state.microphone);
            let wav = tokio::time::timeout(
                MICROPHONE_TEST_TIMEOUT,
                tokio::task::spawn_blocking(move || microphone.test_transcription()),
            )
            .await
            .map_err(|_| "The microphone test timed out.".to_owned())?
            .map_err(|_| "The microphone test could not be completed.".to_owned())??;
            tokio::time::timeout(
                PROVIDER_TEST_TIMEOUT,
                stt.transcribe(
                    &wav,
                    &SttOptions {
                        model: settings.providers.stt_model.clone(),
                        language: settings.stt_language,
                    },
                ),
            )
            .await
            .map_err(|_| ProviderError::TimedOut.to_string())?
            .map(|_| ())
            .map_err(|error| error.to_string())
        }
        .await,
        SecretProvider::Tts => async {
            let tts = create_tts(&settings, &state.secrets)?;
            if tts.uses_sapi() {
                let cancel = AtomicBool::new(false);
                tokio::task::spawn_blocking(move || speak_sapi("Awaaz Cursor is ready.", 1.0, &cancel))
                    .await
                    .map_err(|_| "Windows speech synthesis failed.".to_owned())?
            } else {
                tokio::time::timeout(
                    PROVIDER_TEST_TIMEOUT,
                    tts.synthesize(
                        "Awaaz Cursor is ready.",
                        &TtsOptions {
                            voice_id: settings.providers.voice_id.clone(),
                            rate: settings.voice.rate,
                        },
                    ),
                )
                .await
                .map_err(|_| ProviderError::TimedOut.to_string())?
                .map(|_| ())
                .map_err(|error| error.to_string())
            }
        }
        .await,
    };
    let provider_name = match provider_kind {
        SecretProvider::Llm => "llm",
        SecretProvider::Stt => "stt",
        SecretProvider::Tts => "tts",
    };
    Ok(ProviderTestResult {
        provider: provider_name,
        ok: outcome.is_ok(),
        error: outcome.err().map(safe_test_error),
    })
}

#[tauri::command]
async fn play_voice_sample(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let settings = state.settings_snapshot()?;
    if !settings.onboarding_complete {
        return Err("Complete setup before playing a provider voice sample.".to_owned());
    }
    let tts = create_tts(&settings, &state.secrets)?;
    let player = Arc::clone(&state.audio_player);
    let cancel = Arc::new(AtomicBool::new(false));
    let task_cancel = Arc::clone(&cancel);
    let player_for_playback = Arc::clone(&player);
    let text = if tts.uses_sapi() {
        "Awaaz Cursor is ready. I can help you with this screen.".to_owned()
    } else {
        match settings.ui_language {
            Language::Urdu => {
                "آواز کرسر تیار ہے۔ میں اس اسکرین پر آپ کی مدد کر سکتا ہوں۔".to_owned()
            }
            Language::English => {
                "Awaaz Cursor is ready. I can help you with this screen.".to_owned()
            }
            Language::RomanUrdu => {
                "Awaaz Cursor tayyar hai. Main is screen par aap ki madad kar sakta hoon."
                    .to_owned()
            }
        }
    };
    let result = tokio::time::timeout(VOICE_SAMPLE_TIMEOUT, async move {
        match &tts {
            TtsBackend::Sapi => {
                let text = text.clone();
                tokio::task::spawn_blocking(move || {
                    speak_sapi(&text, settings.voice.rate, &task_cancel)
                })
                .await
                .map_err(|_| "Windows speech synthesis failed.".to_owned())?
                .map_err(|_| "Windows speech synthesis failed.".to_owned())?;
            }
            TtsBackend::Uplift(_) => {
                let audio = tts
                    .synthesize(
                        &text,
                        &TtsOptions {
                            voice_id: settings.providers.voice_id.clone(),
                            rate: settings.voice.rate,
                        },
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                let player = Arc::clone(&player_for_playback);
                tokio::task::spawn_blocking(move || player.play(&audio, settings.voice.rate))
                    .await
                    .map_err(|_| "Audio playback failed.".to_owned())??;
                let player = Arc::clone(&player_for_playback);
                tokio::task::spawn_blocking(move || player.wait())
                    .await
                    .map_err(|_| "Audio playback failed.".to_owned())?
                    .map_err(|_| "Audio playback failed.".to_owned())?;
            }
        }
        Ok::<(), String>(())
    })
    .await;
    if result.is_err() {
        cancel.store(true, std::sync::atomic::Ordering::Release);
        player.stop();
    }
    result.map_err(|_| "The voice sample timed out.".to_owned())?
}

fn safe_test_error(error: String) -> String {
    if !error.is_empty() && error.len() <= 240 && !error.chars().any(char::is_control) {
        error
    } else {
        "The provider test failed.".to_owned()
    }
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn create_tray(app: &AppHandle) -> Result<(), String> {
    let ask = MenuItem::with_id(app, "ask", "Ask Awaaz", true, None::<&str>)
        .map_err(|_| "The tray menu could not be created.".to_owned())?;
    let settings = MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)
        .map_err(|_| "The tray menu could not be created.".to_owned())?;
    let pause = MenuItem::with_id(app, "pause", "Pause / Resume", true, None::<&str>)
        .map_err(|_| "The tray menu could not be created.".to_owned())?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)
        .map_err(|_| "The tray menu could not be created.".to_owned())?;
    let menu = Menu::with_items(app, &[&ask, &settings, &pause, &quit])
        .map_err(|_| "The tray menu could not be created.".to_owned())?;
    let icon = app
        .default_window_icon()
        .ok_or_else(|| "The application icon is unavailable.".to_owned())?
        .clone();
    let tray = TrayIconBuilder::with_id("awaaz-tray")
        .icon(icon)
        .tooltip("Awaaz Cursor")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "ask" => {
                show_main(app);
                let _ = app.emit_to("main", "ask-requested", ());
            }
            "settings" => show_main(app),
            "pause" => {
                if let Some(state) = app.try_state::<AppState>() {
                    let paused = state
                        .session
                        .snapshot()
                        .map(|snapshot| snapshot.paused)
                        .unwrap_or(false);
                    let _ = state.session.set_paused(!paused);
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .build(app)
        .map_err(|_| "The system tray icon could not be created.".to_owned())?;
    app.manage(tray);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .expect("Awaaz Cursor requires per-monitor DPI awareness");

    tauri::Builder::default()
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .setup(|app| {
            let main_window = app
                .get_webview_window("main")
                .ok_or_else(|| "The main window could not be initialized.".to_owned())?;
            crate::foreground::exclude_from_capture(main_window.hwnd()?)?;
            let store = SettingsStore::new(app.handle())?;
            let settings = store.load_or_default();
            let secrets = SecretStore::new()?;
            let microphone = Arc::new(Microphone::new()?);
            let player = Arc::new(AudioPlayer::new()?);
            let overlay = Arc::new(OverlayManager::new(app.handle())?);
            let input_config = Arc::new(RwLock::new(InputConfig {
                hotkey: settings.hotkey.clone(),
                paused: false,
            }));
            let history = Arc::new(Mutex::new(SessionHistory::new()));
            let diagnostics = Arc::new(DiagnosticLog::new(app.handle())?);
            let session = SessionController::new(
                app.handle().clone(),
                Arc::clone(&microphone),
                Arc::clone(&player),
                Arc::clone(&overlay),
                Arc::clone(&input_config),
                Arc::clone(&history),
                Arc::clone(&diagnostics),
                settings.ui_language,
            )?;
            app.manage(AppState {
                settings: Mutex::new(settings),
                store,
                secrets,
                session: session.clone(),
                input_config: Arc::clone(&input_config),
                input_hooks: Mutex::new(None),
                microphone,
                audio_player: player,
                history,
            });
            session.refresh()?;
            let actions = InputActionsAdapter::new(session);
            match InputHooks::spawn(actions, input_config) {
                Ok(hooks) => {
                    *app.state::<AppState>()
                        .input_hooks
                        .lock()
                        .map_err(|_| "Input hooks could not be stored.".to_owned())? = Some(hooks);
                }
                Err(error) => {
                    let _ = app.emit_to("main", "input-error", error);
                }
            }
            let settings = app.state::<AppState>().settings_snapshot()?;
            let _ = crate::startup::set_start_with_windows(settings.start_with_windows);
            create_tray(app.handle())?;
            main_window.show()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            export_settings,
            import_settings,
            set_provider_key,
            clear_provider_key,
            has_provider_key,
            get_session_state,
            start_typed_session,
            start_voice_session,
            finish_voice_session,
            cancel_session,
            advance_session,
            back_session,
            repeat_session,
            retry_session,
            set_paused,
            clear_history,
            test_microphone,
            test_provider,
            play_voice_sample,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Awaaz Cursor");
}
